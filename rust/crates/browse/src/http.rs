//! A tiny blocking HTTP/1.1 client for the local relay, with a small keep-alive connection pool.
//!
//! Phase 5b: warm calls reuse pooled connections (checked out per request, so concurrent calls still
//! parallelise; at most `MAX_POOLED` idle connections are kept per authority). A pooled connection is
//! reused only when it is provably clean: the previous response was length- or chunk-framed and fully
//! consumed, it did not ask to close, nothing is buffered unread, and a 1 ms peek shows the peer has
//! neither closed the socket nor sent anything unexpected. Anything else is discarded and reconnected.
//! Error classification is unchanged: connect failure is `Unreachable` (nothing was sent), everything
//! after is `Io` (the request may have been delivered), so `relay::authorized`'s retry law still holds.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::Duration;

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

pub enum Error {
    /// Nothing accepted the connection: the request was never sent.
    Unreachable(io::Error),
    /// The request may have reached the server.
    Io(io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unreachable(e) | Error::Io(e) => e.fmt(f),
        }
    }
}

struct Pooled {
    authority: String,
    reader: BufReader<TcpStream>,
}

const MAX_POOLED: usize = 4;

static POOL: Mutex<Vec<Pooled>> = Mutex::new(Vec::new());

/// Drops every pooled connection. Called when the relay is known gone/restarting so the next request
/// reconnects against the new instance instead of probing a corpse.
pub fn invalidate_pool() {
    let mut pool = POOL.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    pool.clear();
}

/// Takes an idle pooled connection for `authority` out of the pool, if one is still alive (see module docs).
fn checkout(authority: &str) -> Option<Pooled> {
    let candidate = {
        let mut pool = POOL.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let index = pool.iter().rposition(|conn| conn.authority == authority)?;
        pool.remove(index)
    };
    if candidate.reader.buffer().is_empty() && peer_idle(candidate.reader.get_ref()) {
        Some(candidate)
    } else {
        None
    }
}

fn checkin(conn: Pooled) {
    let mut pool = POOL.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let same_authority = pool.iter().filter(|held| held.authority == conn.authority).count();
    if pool.len() < MAX_POOLED * 4 && same_authority < MAX_POOLED {
        pool.push(conn);
    }
}

/// Whether the peer is still attached and quiet: a 1 ms peek times out when the socket is open and idle,
/// returns 0 when the peer closed it, and returns data when something unexpected arrived (both unusable).
fn peer_idle(stream: &TcpStream) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1)));
    let mut buf = [0u8; 1];
    matches!(stream.peek(&mut buf), Err(error) if error.kind() == io::ErrorKind::WouldBlock || error.kind() == io::ErrorKind::TimedOut)
}

pub fn request(
    endpoint: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout: Option<Duration>,
) -> Result<Response, Error> {
    let authority = endpoint.trim_start_matches("http://").trim_end_matches('/');
    let mut reader = match checkout(authority) {
        Some(conn) => conn.reader,
        None => {
            let addr = authority
                .to_socket_addrs()
                .map_err(Error::Unreachable)?
                .next()
                .ok_or_else(|| Error::Unreachable(io::Error::other("no address")))?;
            let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(Error::Unreachable)?;
            browse_core::perf::inc_proxy_tcp_connect();
            BufReader::new(stream)
        }
    };
    reader.get_ref().set_read_timeout(timeout).map_err(Error::Io)?;
    reader.get_ref().set_nodelay(true).ok();
    let body = body.unwrap_or_default();
    // No `Connection: close`: HTTP/1.1 keep-alive is the default, and the pool reuses the connection.
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nAccept: application/json\r\nOpenCode-Browser-Client-Pid: {}\r\n",
        std::process::id()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if method != "GET" {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    reader
        .get_mut()
        .write_all(head.as_bytes())
        .and_then(|_| reader.get_mut().write_all(body))
        .map_err(Error::Io)?;
    let (response, reusable) = read_response(reader).map_err(Error::Io)?;
    if let Some(reader) = reusable {
        checkin(Pooled { authority: authority.to_string(), reader });
    }
    Ok(response)
}

/// Reads one response off `reader`. The `BufReader` comes back only when the connection is cleanly
/// reusable (fully consumed length/chunk framing, no `connection: close`, nothing buffered unread).
fn read_response(mut reader: BufReader<TcpStream>) -> io::Result<(Response, Option<BufReader<TcpStream>>)> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not an HTTP response"))?;
    let (mut length, mut chunked, mut close) = (None, false, false);
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            length = value.parse::<usize>().ok();
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.eq_ignore_ascii_case("chunked");
        } else if name.eq_ignore_ascii_case("connection") {
            close = value.split(',').any(|token| token.trim().eq_ignore_ascii_case("close"));
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            line.clear();
            reader.read_line(&mut line)?;
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk"))?;
            if size == 0 {
                // Consume the trailer section through its terminating empty line, or the pool desyncs.
                loop {
                    line.clear();
                    let read = reader.read_line(&mut line)?;
                    if read == 0 || line == "\r\n" || line == "\n" {
                        break;
                    }
                }
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..])?;
            reader.read_line(&mut line)?;
        }
        let reusable = !close && reader.buffer().is_empty();
        Ok((Response { status, body }, reusable.then_some(reader)))
    } else if let Some(length) = length {
        body.resize(length, 0);
        reader.read_exact(&mut body)?;
        let reusable = !close && reader.buffer().is_empty();
        Ok((Response { status, body }, reusable.then_some(reader)))
    } else {
        // EOF-framed: the peer is closing anyway, so the connection cannot be reused.
        reader.read_to_end(&mut body)?;
        Ok((Response { status, body }, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A keep-alive HTTP/1.1 server on loopback: answers `ok` with a content-length, then serves the
    /// next request on the same connection. Counts accepted connections.
    fn serve_once(accepts: Arc<AtomicUsize>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                accepts.fetch_add(1, Ordering::SeqCst);
                let mut reader = BufReader::new(stream);
                loop {
                    // Read one request: header block, then its content-length body if any.
                    let mut length = 0usize;
                    let mut line = String::new();
                    let mut got = false;
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                got = true;
                                if let Some((name, value)) = line.split_once(':') {
                                    if name.eq_ignore_ascii_case("content-length") {
                                        length = value.trim().parse().unwrap_or(0);
                                    }
                                }
                                if line == "\r\n" || line == "\n" {
                                    break;
                                }
                            }
                        }
                    }
                    if !got {
                        break;
                    }
                    if length > 0 {
                        let mut sink = vec![0u8; length];
                        if reader.read_exact(&mut sink).is_err() {
                            break;
                        }
                    }
                    if reader.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").is_err() {
                        break;
                    }
                }
            }
        });
        endpoint
    }

    #[test]
    fn warm_requests_reuse_one_connection_and_invalidation_reconnects() {
        // One test for both halves: the pool is process-global, so parallel tests must not fight over it.
        let accepts = Arc::new(AtomicUsize::new(0));
        let endpoint = serve_once(accepts.clone());
        for _ in 0..3 {
            let response = request(&endpoint, "GET", "/version", &[], None, Some(Duration::from_secs(5))).map_err(|e| e.to_string()).unwrap();
            assert_eq!(response.status, 200);
            assert_eq!(response.body, b"ok");
        }
        assert_eq!(accepts.load(Ordering::SeqCst), 1, "warm pooled requests must not reconnect");
        invalidate_pool(); // drop the pooled socket; the server sees EOF and accepts anew next time
        assert!(request(&endpoint, "GET", "/version", &[], None, Some(Duration::from_secs(5))).is_ok());
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
    }
}
