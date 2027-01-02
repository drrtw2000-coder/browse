//! Phase 0 perf counters (god-level fixing plan): process-wide, env-gated (`OPENCODE_BROWSER_PERF=1`).
//!
//! When disabled every increment is a single cached-bool check and snapshots read zeros; tool
//! results are never altered. The relay and the stdio proxy each emit one `[browse perf]` JSON
//! line per completed call (stderr), and the stress/perf harness turns successive cumulative
//! snapshots into per-section deltas. Counters are cumulative for the life of the process.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

static ENABLED: OnceLock<bool> = OnceLock::new();

/// Whether `OPENCODE_BROWSER_PERF` asked for counters (`1`/`true`, case-insensitive). Read once.
pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        matches!(std::env::var("OPENCODE_BROWSER_PERF"), Ok(v) if v.eq_ignore_ascii_case("1") || v.eq_ignore_ascii_case("true"))
    })
}

macro_rules! counter {
    ($name:ident, $field:ident) => {
        static $name: AtomicU64 = AtomicU64::new(0);
        fn $field() -> u64 {
            $name.load(Ordering::Relaxed)
        }
    };
}

counter!(PAGE_EVALS, page_evals);
counter!(PAGE_EVAL_RETRIES, page_eval_retries);
counter!(HELPER_INSTALLS, helper_installs);
counter!(INJECTED_INSTALLS, injected_installs);
counter!(WAIT_CALLS, wait_calls);
counter!(WAIT_IMMEDIATE, wait_immediate);
counter!(WAIT_EVENT_WAKES, wait_event_wakes);
counter!(WAIT_POLL_WAKES, wait_poll_wakes);
counter!(WAIT_TIMEOUTS, wait_timeouts);
counter!(WS_OUT_FRAMES, ws_out_frames);
counter!(WS_OUT_BYTES, ws_out_bytes);
counter!(WS_IN_FRAMES, ws_in_frames);
counter!(WS_IN_BYTES, ws_in_bytes);
counter!(WS_OUT_FULL, ws_out_full);
counter!(PROXY_ENSURE_CALLS, proxy_ensure_calls);
counter!(PROXY_PROBES, proxy_probes);
counter!(PROXY_TOKEN_LOADS, proxy_token_loads);
counter!(PROXY_TCP_CONNECTS, proxy_tcp_connects);
counter!(HOST_SLEEPS, host_sleeps);
counter!(HOST_SLEEP_MS, host_sleep_ms);
counter!(CHALLENGE_SLEEPS, challenge_sleeps);
counter!(POPUP_SLEEPS, popup_sleeps);
counter!(SETTLE_ATTEMPTS, settle_attempts);
counter!(SCREENSHOT_INLINE_SAVES, screenshot_inline_saves);

fn inc(counter: &AtomicU64) {
    if enabled() {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

fn add(counter: &AtomicU64, n: u64) {
    if enabled() && n > 0 {
        counter.fetch_add(n, Ordering::Relaxed);
    }
}

/// One page-eval dispatch (`TabPage::call`/`call_helpers_fn`/`call_value_for_generation`).
pub fn inc_page_eval(retry: bool) {
    inc(&PAGE_EVALS);
    if retry {
        inc(&PAGE_EVAL_RETRIES);
    }
}

/// The helpers payload was installed into a fresh world (first eval in a frame/document).
pub fn inc_helper_install() {
    inc(&HELPER_INSTALLS);
}

/// The Playwright InjectedScript was installed into a world.
pub fn inc_injected_install() {
    inc(&INJECTED_INSTALLS);
}

pub fn inc_wait_call() {
    inc(&WAIT_CALLS);
}

pub fn inc_wait_immediate() {
    inc(&WAIT_IMMEDIATE);
}

/// `wait_until` woke on a subscription change rather than its poll cap.
pub fn inc_wait_event_wake() {
    inc(&WAIT_EVENT_WAKES);
}

/// `wait_until` woke because its poll interval/subscription timeout elapsed.
pub fn inc_wait_poll_wake() {
    inc(&WAIT_POLL_WAKES);
}

pub fn inc_wait_timeout() {
    inc(&WAIT_TIMEOUTS);
}

pub fn inc_ws_out(bytes: u64) {
    inc(&WS_OUT_FRAMES);
    add(&WS_OUT_BYTES, bytes);
}

pub fn inc_ws_in(bytes: u64) {
    inc(&WS_IN_FRAMES);
    add(&WS_IN_BYTES, bytes);
}

pub fn inc_ws_out_full() {
    inc(&WS_OUT_FULL);
}

pub fn inc_proxy_ensure() {
    inc(&PROXY_ENSURE_CALLS);
}

/// One `/version` probe from the proxy client (`ensure()` and its start-polling).
pub fn inc_proxy_probe() {
    inc(&PROXY_PROBES);
}

/// The proxy client read the relay token from disk.
pub fn inc_proxy_token_load() {
    inc(&PROXY_TOKEN_LOADS);
}

/// The proxy client opened a fresh TCP connection to the relay.
pub fn inc_proxy_tcp_connect() {
    inc(&PROXY_TCP_CONNECTS);
}

/// One `execute` host `sleep` (prelude `waitForTimeout`/poll loops), with its duration.
pub fn inc_host_sleep(ms: u64) {
    inc(&HOST_SLEEPS);
    add(&HOST_SLEEP_MS, ms);
}

pub fn inc_challenge_sleep() {
    inc(&CHALLENGE_SLEEPS);
}

pub fn inc_popup_sleep() {
    inc(&POPUP_SLEEPS);
}

pub fn inc_settle_attempt() {
    inc(&SETTLE_ATTEMPTS);
}

/// A screenshot that exceeded the inline byte limit and was diverted to a saved file instead.
pub fn inc_screenshot_inline_save() {
    inc(&SCREENSHOT_INLINE_SAVES);
}

/// Cumulative counter values for this process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub page_evals: u64,
    pub page_eval_retries: u64,
    pub helper_installs: u64,
    pub injected_installs: u64,
    pub wait_calls: u64,
    pub wait_immediate: u64,
    pub wait_event_wakes: u64,
    pub wait_poll_wakes: u64,
    pub wait_timeouts: u64,
    pub ws_out_frames: u64,
    pub ws_out_bytes: u64,
    pub ws_in_frames: u64,
    pub ws_in_bytes: u64,
    pub ws_out_full: u64,
    pub proxy_ensure_calls: u64,
    pub proxy_probes: u64,
    pub proxy_token_loads: u64,
    pub proxy_tcp_connects: u64,
    pub host_sleeps: u64,
    pub host_sleep_ms: u64,
    pub challenge_sleeps: u64,
    pub popup_sleeps: u64,
    pub settle_attempts: u64,
    pub screenshot_inline_saves: u64,
}

pub fn snapshot() -> Snapshot {
    Snapshot {
        page_evals: page_evals(),
        page_eval_retries: page_eval_retries(),
        helper_installs: helper_installs(),
        injected_installs: injected_installs(),
        wait_calls: wait_calls(),
        wait_immediate: wait_immediate(),
        wait_event_wakes: wait_event_wakes(),
        wait_poll_wakes: wait_poll_wakes(),
        wait_timeouts: wait_timeouts(),
        ws_out_frames: ws_out_frames(),
        ws_out_bytes: ws_out_bytes(),
        ws_in_frames: ws_in_frames(),
        ws_in_bytes: ws_in_bytes(),
        ws_out_full: ws_out_full(),
        proxy_ensure_calls: proxy_ensure_calls(),
        proxy_probes: proxy_probes(),
        proxy_token_loads: proxy_token_loads(),
        proxy_tcp_connects: proxy_tcp_connects(),
        host_sleeps: host_sleeps(),
        host_sleep_ms: host_sleep_ms(),
        challenge_sleeps: challenge_sleeps(),
        popup_sleeps: popup_sleeps(),
        settle_attempts: settle_attempts(),
        screenshot_inline_saves: screenshot_inline_saves(),
    }
}

impl Snapshot {
    /// Per-field `self - earlier`, saturating at zero (counters only grow within a process).
    pub fn since(&self, earlier: Snapshot) -> Snapshot {
        Snapshot {
            page_evals: self.page_evals.saturating_sub(earlier.page_evals),
            page_eval_retries: self.page_eval_retries.saturating_sub(earlier.page_eval_retries),
            helper_installs: self.helper_installs.saturating_sub(earlier.helper_installs),
            injected_installs: self.injected_installs.saturating_sub(earlier.injected_installs),
            wait_calls: self.wait_calls.saturating_sub(earlier.wait_calls),
            wait_immediate: self.wait_immediate.saturating_sub(earlier.wait_immediate),
            wait_event_wakes: self.wait_event_wakes.saturating_sub(earlier.wait_event_wakes),
            wait_poll_wakes: self.wait_poll_wakes.saturating_sub(earlier.wait_poll_wakes),
            wait_timeouts: self.wait_timeouts.saturating_sub(earlier.wait_timeouts),
            ws_out_frames: self.ws_out_frames.saturating_sub(earlier.ws_out_frames),
            ws_out_bytes: self.ws_out_bytes.saturating_sub(earlier.ws_out_bytes),
            ws_in_frames: self.ws_in_frames.saturating_sub(earlier.ws_in_frames),
            ws_in_bytes: self.ws_in_bytes.saturating_sub(earlier.ws_in_bytes),
            ws_out_full: self.ws_out_full.saturating_sub(earlier.ws_out_full),
            proxy_ensure_calls: self.proxy_ensure_calls.saturating_sub(earlier.proxy_ensure_calls),
            proxy_probes: self.proxy_probes.saturating_sub(earlier.proxy_probes),
            proxy_token_loads: self.proxy_token_loads.saturating_sub(earlier.proxy_token_loads),
            proxy_tcp_connects: self.proxy_tcp_connects.saturating_sub(earlier.proxy_tcp_connects),
            host_sleeps: self.host_sleeps.saturating_sub(earlier.host_sleeps),
            host_sleep_ms: self.host_sleep_ms.saturating_sub(earlier.host_sleep_ms),
            challenge_sleeps: self.challenge_sleeps.saturating_sub(earlier.challenge_sleeps),
            popup_sleeps: self.popup_sleeps.saturating_sub(earlier.popup_sleeps),
            settle_attempts: self.settle_attempts.saturating_sub(earlier.settle_attempts),
            screenshot_inline_saves: self.screenshot_inline_saves.saturating_sub(earlier.screenshot_inline_saves),
        }
    }

    /// Flat JSON object with every counter, for `[browse perf]` stderr lines the harness parses.
    pub fn to_json(&self) -> String {
        format!(
            concat!(
                "{{\"page_evals\":{},\"page_eval_retries\":{},\"helper_installs\":{},\"injected_installs\":{},",
                "\"wait_calls\":{},\"wait_immediate\":{},\"wait_event_wakes\":{},\"wait_poll_wakes\":{},\"wait_timeouts\":{},",
                "\"ws_out_frames\":{},\"ws_out_bytes\":{},\"ws_in_frames\":{},\"ws_in_bytes\":{},\"ws_out_full\":{},",
                "\"proxy_ensure_calls\":{},\"proxy_probes\":{},\"proxy_token_loads\":{},\"proxy_tcp_connects\":{},",
                "\"host_sleeps\":{},\"host_sleep_ms\":{},\"challenge_sleeps\":{},\"popup_sleeps\":{},\"settle_attempts\":{},\"screenshot_inline_saves\":{}}}"
            ),
            self.page_evals,
            self.page_eval_retries,
            self.helper_installs,
            self.injected_installs,
            self.wait_calls,
            self.wait_immediate,
            self.wait_event_wakes,
            self.wait_poll_wakes,
            self.wait_timeouts,
            self.ws_out_frames,
            self.ws_out_bytes,
            self.ws_in_frames,
            self.ws_in_bytes,
            self.ws_out_full,
            self.proxy_ensure_calls,
            self.proxy_probes,
            self.proxy_token_loads,
            self.proxy_tcp_connects,
            self.host_sleeps,
            self.host_sleep_ms,
            self.challenge_sleeps,
            self.popup_sleeps,
            self.settle_attempts,
            self.screenshot_inline_saves,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Snapshot;

    #[test]
    fn since_is_saturating_per_field() {
        let later = Snapshot { page_evals: 10, wait_poll_wakes: 3, ..Snapshot::default() };
        let earlier = Snapshot { page_evals: 4, wait_poll_wakes: 9, ..Snapshot::default() };
        let delta = later.since(earlier);
        assert_eq!(delta.page_evals, 6);
        assert_eq!(delta.wait_poll_wakes, 0);
    }

    #[test]
    fn to_json_is_flat_numbers() {
        let snap = Snapshot { page_evals: 7, screenshot_inline_saves: 2, ..Snapshot::default() };
        let json = snap.to_json();
        assert!(json.starts_with("{\"page_evals\":7,"), "{json}");
        assert!(json.ends_with("\"screenshot_inline_saves\":2}"), "{json}");
        assert!(json.contains("\"settle_attempts\":0"), "{json}");
    }
}
