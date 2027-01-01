# anomalyco/browse v0.5.4 — Runtime Architecture, Bottlenecks & High-Leverage Upgrades

> Research note captured 2027-01-01 (imported from chat). Deep dive on the actual runtime
> architecture, latency/throughput bottlenecks, token economics, and high-leverage
> engineering upgrades for **`anomalyco/browse` v0.5.4** (security topics intentionally excluded).

---

## 1. Where Time, Turns, and Tokens Actually Go (Current Limitations)

### A. The 5-Hop Hot Path + Serialization Tax
Every atomic tool call traverses:
`LLM decode → stdio JSON-RPC → browse mcp → loopback HTTP (127.0.0.1:19988) → browse serve (Rust) → WebSocket JSON → Extension SW → chrome.debugger.sendCommand (CDP) → Renderer IPC → back`.

- Because **plain tools** issue one action per turn, a 10-field form + verify loop pays *LLM inference latency + full context replay + 5 IPC hops* **per field**. By comparison, `turbo-browser-mcp`'s published benchmark on a 10-field form + snapshot shows collapsing 11 sequential turns into 1 batched transaction cuts wall-clock **574 ms → 82 ms (7×)** and cumulative replay tokens **72,614 → 811 (98.9%)** — before even counting LLM TTFT across 10 extra turns.
- OpenCode itself gets `--tools plain` by default (it composes calls in code mode); any MCP client without code mode gets `--tools execute`, running JS in the embedded pure-Rust `psychoscript` VM (`rust/crates/browse-script`). Still, **plain-tool callers have no native `batch` / `fill_form` primitive** (no way to submit 8 fields + wait + assert in one MCP call).
- **Inline file upload bloat:** Inline base64 uploads cap around ~10 MB and burn huge token budgets (`turbo-browser-mcp` measured a 48 KiB PDF inline at **44,728 tokens vs. 85 tokens** by disk path) unless you enable `"Allow access to file URLs"` + `OPENCODE_BROWSER_FILE_ROOTS`.

### B. Per-Tab Head-of-Line Serialization
Browse scales horizontally across tabs (v0.4.0 delivered **2–3× throughput** across up to 32 concurrent tabs via `#533/#525/#530/#516/#524`), **but inside any single tab, every call strictly serializes in arrival order — including pure reads** (`snapshot`, `console`, `screenshot`, `eval`).
- If an action or `wait_for` holds the tab queue for 4 seconds, a concurrent read (`screenshot`, `console`, `snapshot`) stalls behind it.
- Only `handoff`, `demonstrate`, and `dialog` bypass the queue block (`handoff`/`demonstrate` don't hold up subsequent calls; `dialog` never waits).

### C. Focus-Emulation Thrashing Between Calls
Confirmed in Issue **`#246`**: when an action owner finishes, `tabActivity.finish()` disables focus/visibility emulation, flipping `document.visibilityState` to `"hidden"` and firing `blur`. The next call re-enables emulation.
- On live apps that suspend WebSockets, WebRTC streams, collaborative editors, or canvas loops when backgrounded, **every single tool call forces a disconnect/reconnect cycle** (in the `#246` trace, 2–3.5 s of wasted reconnection latency *per call*, while one sustained `execute` script kept both connections alive continuously).
- v0.5.4 (`#1013`) stopped toggling focus emulation on *read-only* calls, which helps pure reads, but action-to-action gaps still thrash unless wrapped inside a single `execute` invocation.

### D. Hard-Coded `pageInResults` Ceilings (Labs, Off by Default)
Browse's inline action-diff feature (`pageInResults`) is its single best round-trip reducer, yet its defaults leave serious performance and accuracy on the table:
- Hard time budget: **300 ms** after an action, **1 s** after navigation — slow React/Next hydration or streaming SSR routinely misses the budget, returning a warning and forcing a second LLM turn anyway.
- Hard size cap: **truncated at 3,000 characters** — dense dashboards, Jira/Linear boards, and tables silently lose the bottom of the DOM where submit buttons and pagination live.
- **Leaves out field values** (agent can't verify a `fill` / mask / autofill result without another call) and **leaves out everything inside iframes**.
- **Zero `page` output inside `execute` scripts** (only target errors append the outline), forcing manual `snapshot()` calls between steps inside JS scripts.
- **Disabled entirely** on lent, read-only, and handed-off tabs.

### E. Snapshot Signal-to-Noise Ceiling
In Matt Van Horn's 16-tool Apple Silicon benchmark, Browse's compact AX outline already measured **~53× smaller than Stagehand's** — so raw verbosity isn't its worst flaw. Its actual structural limits are:
1. **Plain-text blind spots:** Non-semantic `<div>`/`<span>`/canvas/data-grid apps produce visible text that has *no AX line* (Browse appends a counter telling the agent how many plain-text blocks it dropped), forcing extra fallback `eval` turns.
2. **No structural list/table folding:** A 200-row data table emits 200 repeated row subtrees instead of a schema + row slice + query handle.
3. **No automatic subtree delta inside `execute`:** `diff`/`delta` exist on explicit `snapshot` calls, not transparently streamed per DOM mutation.
4. **Raster screenshot waste:** No default downscaled-overview → auto-cropped-ROI loop; repeated full-viewport PNGs dominate vision-token spend and encode latency on high-DPI displays.

### F. Missing Engine Primitives That Force Slow Workarounds
- **No network interception / mocking / asset shedding:** `page.route()` / `page.unroute()` in `rust/crates/browse-script/src/prelude.js` literally throw an unsupported error redirecting to `network.start()` (Issue **`#446`**). You can't abort ads/analytics/trackers/fonts/video to speed up loads, and you can't stub HTTP 500/429 fixtures to test error states without touching backend code.
- **No download handles (`#506`):** Clicking a download link only reports the click; `waitForEvent('download')` is disabled because the extension doesn't hold the `downloads` permission. Concurrent downloads with identical filenames can't be attributed to the initiating tab without filesystem polling races.
- **No `demonstrate` support in cross-site iframes (`#842`):** Doesn't record user actions inside cross-site iframes at all, and multi-iframe field identity collides (`#843`).
- **Wayland / Hyprland compositor `rAF` throttling:** Unfocused workspaces throttle `requestAnimationFrame`, causing `wait_for` and `screenshot` timeouts (v0.5.0 `#603` only added a diagnostic hint, not an alternate tick/wait strategy).
- **No multi-relay multiplexing (`#307`):** One extension links to only *one* relay at a time — switching to a second machine/worktree relay drops the first agent's tabs.
- **No per-tab session/cookie isolation inside one Chromium profile (`#286`):** Every tab shares cookies and `localStorage`; parallel multi-user/multi-tenant testing requires separate full browser profiles.
- **Live 0.x correctness bugs that trigger silent retry loops:**
  - `execute`: `waitForURL` with a full URL returns immediately on any URL prefix match (`#816`); `waitForNavigation` resolves when nothing navigated and misses same-URL POSTs (`#813`); `isVisible()` bug (`#811`).
  - `extension`: repeated handshake timeouts can leave a paired browser stuck offline after reboot/relay restart (`#963`).
  - Firefox WebExtension (beta): synthetic input (`isTrusted: false`), no native file chooser or `alert`/`confirm`/`prompt`, plus silent false successes — `navigate` to a refused port waits 30 s then returns `navigated: true` (`#891`), `press` reports success for ignored Space/arrow keys (`#890`), post-reload `hover` silently no-ops (`#881`), `drag` fails on SortableJS/mousedown-draggable handles (`#871`), and relay restarts close `keepOpen` tabs (`#863`).
- **Human-like input defaults:** Bezier mouse paths, per-key typing cadence, and gliding wheel scrolls are enabled by default and add hundreds of ms to seconds per form/flow unless overridden.
- **Hourly auto-update protocol breaks:** Running MCP clients stop working after relay auto-update protocol bumps until restarted.

---

## 2. Extreme Productivity Upgrades (Systems-Level Engineering Designs)

Because **`anomalyco/browse`** is MIT-licensed and already built on clean Rust crates (`browse-core`, `browse-cdp`, `browse-script` + `psychoscript`), every upgrade below is concrete and buildable in a fork or sidecar without rewriting the stack.

---

### Upgrade 1: Wire `psychoscript`'s Resumable Bytecode VM Into Durable Browser Coroutines
**Why it matters:** In v0.5.0 (`#564`), Browse replaced QuickJS with pure-Rust **`psychoscript`** (34× faster startup and 4.3× faster per program than its TS reference on its 429-program corpus). One of `psychoscript`'s headline capabilities is **byte-level mid-execution checkpointing (`suspend()` / `resume()`)**, serializing live VM stack, closures, and loop indices to a few KB of bytes — and Browse doesn't exploit it yet.

**Design:**
- Turn `handoff()`, `demonstrate()`, and long-running `waitFor()` polls into **durable `psychoscript` yield points**.
- When an `execute` script hits a login/2FA wall on item 47 of a 100-item batch, suspend the VM to `~/.local/state/browse/checkpoints/<id>.bin`, free the worker thread, emit MCP Event `handoff.finished` when the user clicks Continue (already supported in v0.5.0 `#599`), deserialize the exact continuation, and resume at item 47 — **zero LLM turn, zero lost JS locals, survives relay updates/restarts**.
- **Critical constraint (straight from `psychoscript`'s semantics):** `suspend()` rejects if a non-idempotent async host call is in flight (you can't safely replay an un-acknowledged POST), and bytecode snapshots are build-locked. Only checkpoint at explicit safe yield boundaries (`await handoff(...)`, between loop iterations) and tag checkpoints with the relay's `buildId`.

---

### Upgrade 2: Bypass the DOM Altogether — App-Native API Synthesis & Replay
**Why it matters:** The single largest asymptotic speedup in computer use isn't faster clicking — it's **not driving the UI at all**. MIT's *Agent-Native Computer Use* benchmarks (Nov 2026) showed agents bypassing human UI loops via synthesized direct internal APIs ran **40×–55× faster** with **35×–40× fewer tokens** and jumped from **40% → 100% pass rate** (FreeCAD suite: 180.6 min / 127.1M tokens → 4.5 min / 3.1M tokens). Browse already sits *inside* the authenticated runtime, so web apps are dramatically easier to introspect than compiled desktop binaries.

**Three-tier architecture:**
1. **Network-Capture → Typed `execute` Client (zero app changes):**
   Record one flow via `demonstrate` + CDP `Network` events. Infer a typed client schema (endpoint URL templates, HTTP method, CSRF/header extraction rules, GraphQL operation/variables, pagination cursor keys, JSON response paths). Emit a cached helper module keyed by `(origin, route_signature)` that calls `fetch()` directly in the page's authenticated context — turning 30 pagination/modal clicks (~45 s) into concurrent batched fetches (**<1 s, near-zero tokens**). Auto-fall back to DOM driving on HTTP `401/403/422` or response-schema mismatch.
2. **Self-Healing Compiled `demonstrate` Skills:**
   Fix `#842`/`#843` by tagging every recorded step with a composite locator tuple: `(frameOrigin, framePath[], axRole, accessibleName, semanticAnchorText, cssPath, ariaLabel)`. Compile the recording to a **parameterized `execute` script** (`runWorkflow(origin, name, params)`). Execute deterministically with zero LLM calls; invoke the LLM *only* for the single broken step when locator confidence drops below threshold, then patch the cached script in place.
3. **First-Party Dev-Server Bridge (`window.__appBridge` / WebMCP):**
   For apps *you* own, ship a tiny Vite/Next/React dev plugin registering typed WebMCP actions (Browse already has a `webmcp` tool) directly bound to your app's router, query cache (TanStack/Redux/Zustand), and RPC layer. Agents execute state transitions and seed fixtures with static type safety instead of scraping CSS classes. (Wait for DOM assertions *only* in visual/integration checks.)

---

### Upgrade 3: Split Read/Write Lanes + Single-Shot Transaction Primitive
**Why it matters:** Breaks both the per-tab head-of-line queue and the 5-hop round-trip tax.

**Design:**
- **Dual-lane scheduler in `browse-core`:** Separate each tab into:
  - **Exclusive mutation lane:** pointer/keyboard/drag/nav/upload.
  - **Concurrent observation lane:** `console`, `network` ring-buffer reads, `DOMSnapshot` / `AXTree` reads, `screenshot`, and read-only `eval`. Observation calls can return immediately with a monotonically increasing `domEpoch` stamp instead of waiting behind a multi-second action or `wait_for`.
- **Atomic `batch` / `transaction` tool (for `--tools plain` clients and internal `execute`):**
  Execute an ordered array of ops (`[{ fill: ... }, { select: ... }, { click: ... }, { waitFor: ... }, { read: ... }]`) inside **one isolated-world content-script invocation** (with a single `MutationObserver` + settle timer on completion). Returns `{ applied, failedIndex, error, domEpoch, diff }` in **1 CDP round trip** — reproducing `turbo-browser-mcp`'s 7× latency / 98.9% cumulative token savings inside Browse itself.
- **Fix `pageInResults` blind spots:**
  - Make timeout **adaptive** (poll `requestIdleCallback` / `MutationObserver` quiet window for 80 ms up to 1.2 s instead of a hard 300 ms cutoff) so fast SPAs finish in ~90 ms while heavy React transitions don't prematurely bail.
  - Inject same-origin + accessible-frame deltas via CDP `frameId` map (fixes the iframe gap).
  - Return a compact `filledValues` echo (excluding password/OTP inputs) so the agent doesn't need a follow-up snapshot just to confirm an input didn't drop characters.
  - Add `{ autoDiff: true }` on `page.locator.*` calls inside `execute` when desired.

---

### Upgrade 4: CDP `Fetch.enable` Router — "Turbo Mode" Asset Shedding + Deterministic Mocking
**Why it matters:** Issue `#446` already validated the exact architecture on a fork (`browse-core` `TabDriver` trait + `browse-cdp` `Fetch.enable` / `Fetch.requestPaused` + Firefox BiDi `network.addIntercept`, 14 files, +1452/−31). Don't stop at QA mocking — use it as a **throughput multiplier**:

- **`assetMode: "lean"` (default for data/workflow tabs):** Abort telemetry/analytics domains, ad networks, video/audio streams, webfonts, and non-content images (`ResourceType::Image | Media | Font` with an opt-out allowlist for captchas/visual QA). On modern SaaS SPAs this routinely drops page weight 60–85%, slashes `networkidle` settle latency, and dramatically lowers Chromium renderer RAM/CPU when fanning out 16–32 concurrent tabs.
- **Deterministic QA fixtures:** Stub `500`, `429`, latency jitter, and golden JSON payloads per tab directly inside `execute` via `page.route()`, testing every error/empty/loading state in milliseconds without mutating backend state.

---

### Upgrade 5: Perception Pipeline Upgrade — Subtree Hashing, Table Folding & Two-Stage Vision
**Why it matters:** Keeps Browse's ~53× snapshot advantage over Stagehand while compressing the remaining high-token workloads (dashboards, lists, chats, visual checks).

1. **Incremental Merkle-hashed AX diffs:** Compute a fast 64-bit hash (`xxh64`) per AX subtree inside the extension/CDP parser. Persist `lastTree` per tab keyed by `domEpoch`. After any mutation, emit **only changed/added/removed subtrees** (exact ref IDs preserved for unchanged subtrees) — eliminating the 3,000-character truncation cliff because an unchanged header/sidebar/nav costs ~0 bytes.
2. **Repeated-sibling Table/List Folding:** When a container has `> N` children sharing the same structural role signature (e.g., Jira rows, Gmail threads, GitHub PRs, Stripe invoices), fold them into:
   ```json
   { "list": "t1", "count": 142, "cols": ["status","title","author","updated"], "sample": [...first 3...], "query": "browse.query('t1', fn)" }
   ```
   The agent gets exact schema + sample + programmatic filter handle instead of burning 4,000 tokens reading rows 4–142.
3. **Plain-text fallback merge:** Automatically emit visible non-ARIA leaf text nodes that sit outside the AX tree (fixing the "N plain text blocks omitted" warning that currently wastes an extra `eval` turn).
4. **Two-stage vision:** Default screenshots to low-res WebP/JPEG overview (`scale: 0.5`, ~70–85% fewer bytes than full Retina PNG) paired with optional numeric ref-overlay boxes (Set-of-Mark). Automatically emit a high-res cropped PNG *only* around `screenshot_diff` changed bounding boxes or a failed locator region.

---

### Upgrade 6: Kill Background Stalls, Focus Thrashing & Fan-Out Friction
1. **Session-scoped focus lease (fixes `#246`):** Add `keepFocusEmulated: true` (opt-in per tab, auto-released on idle TTL / close) so live WebSocket/WebRTC/canvas apps stay continuously connected across separate tool calls without 2–3.5 s reconnect storms.
2. **Non-`rAF` waits for unfocused compositors:** On Wayland/Hyprland (where unfocused workspaces freeze `rAF`), switch wait loops to CDP `DOM`/network events + `MutationObserver` + wall-clock timers, and expose a `HeadlessExperimental.beginFrame` fallback when driving Chromium headless panes.
3. **Built-in parallel fan-out primitive:** Add `context.mapPages(targets, workerFn, { concurrency: 8, assetMode: "lean", contactSheet: true })` directly on top of Browse's 32-tab pool with per-origin concurrency caps, automatic tab recycling (reuse warm tab contexts instead of paying cold tab creation + `chrome.debugger.attach` per URL), and a **single Rust-stitched PNG contact sheet** + compact JSON array output — reviewing 12 page states/viewports takes *one* image token budget and *one* glance.
4. **Download event handle (fixes `#506`):** Request `downloads` as an *optional* permission (matching how Browse handles Labs optional permissions like `contextMenus`/`clipboardWrite`), bind `chrome.downloads.onCreated` via opener/initiating tab ID, and expose `await page.waitForEvent('download')` returning `{ path, bytes, sha256, state }`.

---

### Upgrade 7: Closed-Loop Dev Watch Daemon + Reverse Element Inspector
**Why it matters:** Right now, coding-agent browser verification is pull-based and slow (edit → save → finish turn → ask agent to open browser → wait → screenshot → diagnose). Flip it to **push-based, zero-LLM fast-fail**:

- **HMR Watch Sidecar:** Subscribe to Vite/Next/Turbopack HMR completion events + a persistent `localhost` tab (or v0.5.4's new OpenCode Desktop `in-app` pane `#1005`). Every reload triggers a ~200–400 ms deterministic assertion bundle: zero uncaught exceptions, zero console errors, zero HTTP `≥400`, zero hydration mismatches, zero horizontal overflow across `[375, 768, 1440]` widths, and `screenshot_diff` against last-good commit. **Only on failure**, push a compact structured failure packet + cropped diff PNG back into the agent loop — eliminating manual "check localhost" prompts entirely.
- **Reverse Multi-Element Picker (`#256`):** Add a hotkey (`Alt+Click`) in the real browser that captures *non-default computed CSS diff* + minimal DOM subtree + **React fiber / Vue component stack with dev-build source `file:line`** + last 10 console/network failures + cropped element screenshot, injecting it straight into the active OpenCode session. Cuts frontend bug-repro-to-edit cycles to seconds.

---

### Upgrade 8: True Multi-Agent Multiplexing (`#307` + Container Routing)
- Replace the extension's singleton relay WebSocket with **`Map<RelayId, RelayConn>`** with strict tab-to-relay ownership (already proven feasible in the `#307` prototype). Multiple coding agents running in parallel git worktrees/machines can then share one browser window without kicking each other offline.
- Pair tab creation with explicit **container/profile pools** (Firefox Multi-Account Containers or pre-paired Chrome profiles mapped to role aliases like `admin`, `viewer`, `tenant-b`), so `tabs.new({ role: 'admin' })` works concurrently alongside `tabs.new({ role: 'viewer' })` with zero logout/cookie collision.

---

## 3. Highest-ROI Configuration Today (Before Forking Anything)

If you want maximum speed out of stock **v0.5.4** immediately:

```bash
export OPENCODE_BROWSER_HUMAN_INPUT=0
export OPENCODE_BROWSER_LABS=pageInResults,staleSnapshot,inputFrame,pdf,hold,shiftEnter
export OPENCODE_BROWSER_TOOLS=execute   # or keep plain inside OpenCode's native code mode
export OPENCODE_BROWSER_IDLE_TAB_TTL_MS=0  # keep warm tabs alive across long sessions
browse restart
```

**Operational habits that multiply speed right now:**
- **Batch inside one `execute` call** whenever interacting with visibility-sensitive apps (avoids the `#246` `blur`/`hidden` reconnect penalty between calls).
- **Use named persistent tabs (`tabs` `action: "new"` with `id` + `keepOpen: true`)** so warm SPAs stay hydrated and logged in across tasks.
- **Prefer Chromium over Firefox WebExtension for heavy automation** until `#863`, `#871`, `#881`, `#890`, and `#891` are resolved.
- **Avoid `waitForURL(fullUrl)` and same-URL `waitForNavigation()` inside `execute`** (`#816`, `#813`) — poll `location.href` / DOM sentinel or network completion explicitly instead.
- **Prefer disk paths + `OPENCODE_BROWSER_FILE_ROOTS` (plus "Allow access to file URLs")** over inline base64 uploads.

**Highest ROI build order if forking:**
1. **`#446` `Fetch.enable` router + `assetMode: "lean"`** (smallest diff, instant load-time + RAM + QA payoff).
2. **Dual-lane scheduler + atomic `batch` + adaptive `pageInResults` + `keepFocusEmulated`** (eliminates IPC/turn/reconnect overhead on every workflow).
3. **Network-capture → typed `fetch()` API synthesizer + `demonstrate` iframe fix (`#842`/`#843`)** (the real 40×–55× jump).
4. **`psychoscript` durable `suspend()`/`resume()` checkpoints + HMR watch daemon + `#307` multi-relay**.
