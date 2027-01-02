# Browse Fork — God-Level Fixing Plan

**Scope:** research/plan only. No implementation in this document. Every step below is
sized to land as its own revertible PR behind a flag, gated by the Phase 0 harness.
Fork goals, in order: **extreme speed, autonomy, productivity** — driving the user's
real Chrome profile through the MV3 extension as the primary path.

**Base:** browse v0.5.4 at `3382082`. All `file:line` references are to that tree.

---

## 0. Laws of the fork (non-negotiable invariants)

1. **Counters before claims.** No hot-path change merges without a harness section or
   counter proving it. Structural budgets (eval counts, poll wakes, bytes, queue wait)
   are the acceptance currency; wall-clock wins are ABBA medians on the target machine.
2. **Correctness before parallelism.** No concurrent read may run while a write-back
   (`rememberRefs`) can interleave on the same frame. Pure reads parallelize; registry
   commits serialize per frame.
3. **Same-tab mutation serializes as transactions; cross-tab parallelizes; global is
   reserved** for dialog answer, handoff start, demonstrate, and `tabs close` Scope::All.
4. **Event-first waits.** Every waiter: check predicate → subscribe → wait for
   change-or-deadline. Polls survive only as documented heartbeat fallbacks with counters.
5. **Nothing page-visible.** Isolated worlds only; no dispatched custom events, no DOM
   writes beyond the action semantics already accepted (`scripts.rs` rationale). No
   `Fetch.enable` blanket interception; no offscreen socket sidecar (see §9 spikes).
6. **Human-on and human-off are different profiles.** Never silently mix their budgets.
   `fill` human-off stays a single `insert_text`. Human pacing distributions are
   stealth surface: `key_interval_ms` mean ≈93 ms (`human.rs:253`), dwell absorbed by
   `before_key` (`human.rs:332`) — do not "optimize" by removing dwell; it is not added time.
7. **Legacy path stays behind a flag until its replacement passes the gate**, then is
   deleted in one cleanup PR. Generated surfaces (`features.json`, `protocol.json`)
   regenerate via `bun run gen:protocol`, never hand-edited Rust tables.
8. **Real-profile is primary.** Direct-CDP managed-profile is a variant track (§10),
   gated on explicit acceptance of losing default-profile login state.

**Fork-owned semantics** (upstream fixes were closed unmerged — do not wait for them):
`waitForURL` whole-URL string match and `waitForNavigation` same-URL/timeout-throw
(`anomalyco/browse` #933/#934, closed, `merged_at: null`).

---

## 1. Target architecture (delta only)

```
LLM ──stdio──> browse proxy (mcp.rs / mcp_order.rs)      [alias learning, pooled client]
              ──HTTP keep-alive──> relay (serve.rs)       [TabLane authority, counters]
              ──WS──> extension SW (void handle, agent-relay.ts:438)  [unchanged dispatch]
              ──chrome.debugger──> renderer isolated world
                                   ├─ pure capture (Read lane)
                                   ├─ commitRefs (Write lane, per frame)
                                   └─ action tx: plan → CDP input → verifyHit
Waits: TabPage event bus ──> settle / challenge / popups / prelude / webmcp (event-first)
Execute: psychoscript VM ──host──> same tools, same lanes (host.rs:891 run_async)
```

The relay — not the proxy, not the SW — becomes the single lane authority. The proxy
only stops *spurious* contention for single-agent clients; the SW dispatch stays
`void commands.handle(current, event.data)` (`agent-relay.ts:436-438`) because lanes
make concurrency safe upstream.

---

## 2. Phase 0 — Measurement substrate (gate for everything)

**Why first:** `stress/perf/stack.ts` measures the wrong thing — it spawns `serve`,
POSTs `/tools/call` directly (`stack.ts:146`), deletes `OPENCODE_BROWSER_HUMAN_INPUT`
(`stack.ts:114-115`), and sets human off (`stack.ts:165`). The shipped default
(stdio proxy + human-on) is unmeasured. Sections today: `core,first,tabs,eval,scale`
(`run.ts:18`).

### 2.1 Instrumentation (env-gated, zero-cost when off)

`OPENCODE_BROWSER_PERF=1` enables a `PerfCounters` (Arc<Mutex<…>>) threaded through
`ToolContext`, incremented at existing boundaries — no new hot-path behavior:

| Counter | Seam | File:line |
|---|---|---|
| page evals per tool call, by helper name | `call_value`/`call_element` | `browse-page/src/page.rs` |
| CDP commands by method bucket, eval bytes in/out | driver `evaluate`/`send` | `browse-cdp/src/lib.rs` |
| WS frames/bytes both directions, max queue depth | actor loop | `browse-core/src/ws.rs:32` (`Outbound::Text/Ping`) |
| `wait_until` wake kind: predicate-first / event / heartbeat-poll / timeout | `wait_until` | `page.rs:526-543` |
| sleep-loop iterations | challenge, popups, prelude | `challenge.rs:263`, `aftermath.rs:248`, `prelude.js:653,669` |
| lane wait ns, lane hold ns, busy rejections | Phase 1 lanes | `browse-relay/src/serve.rs:797+` |
| proxy ensure-probes, token reloads, TCP connects | proxy client | `browse/src/relay.rs:80,345,358`; `browse/src/http.rs:27,41,46` |
| compile-queue wait | compile slots | `browse-script/src/host.rs:26,638` |

Counters surface only under the env flag (sidecar in the harness), never in normal
tool results — zero token cost in production.

### 2.2 Harness extensions (`stress/perf/`)

- `Stack.callViaStdio(args)`: spawn the same bin's MCP stdio entrypoint against the
  stack's isolated `OPENCODE_BROWSER_HOME`/port (`stack.ts:112`), speak JSON-RPC
  `initialize` → `tools/call`, measure end-to-end including proxy ensure/token/connect.
  Titles: keep relay-direct as diagnostic section `core`, add shipped-path sections.
- New sections in `run.ts` `SECTIONS`: `proxy` (200 sequential small calls via stdio),
  `human` (type/click with `settings humanInput:on`, `stack.ts:165` path inverted),
  `contention` (N=1,4,16 tabs × mixed read/write calls, reuses `--scale` machinery),
  `snapshot` (dense fixture, reports chars + items + truncated counts),
  `waits` (challenge-sim, popup-spawning, mutation-stream fixtures; reports poll wakes).
- New fixtures in `fixtures.ts`: `/dense-dom` (10k nodes), `/iframe-heavy`,
  `/slow-third-party` (delayed local script/img routes — deterministic, no WAN),
  `/chatty` (continuous DOM mutations), pasting/slow-typing form.
- ABBA `--compare` already alternates base/head (`run.ts:44`, thresholds in
  `stress/perf/README.md`); `--strict` becomes the merge gate per phase after baseline.

**Gate 0:** `bun stress/perf/run.ts --sections proxy,human,contention,snapshot,waits`
runs green; `--compare <base-bin>` reproduces shipped-path numbers. No product behavior
change except counters.

---

## 3. Phase 1 — Lanes + ref-registry v2 (the foundation; everything depends on this)

### 3.1 The two-cause ordering bug (fix both halves)

- **Proxy phantom contention:** `TabKey::may_alias` returns `true` for every
  Id↔Chosen pair (`mcp_order.rs:32`; tickets at `:52 mode()`, `:103/:215 is_ready`).
  One proxy serializes cross-tab work needlessly.
- **Mutating reads:** snapshot calls `rememberRefs` (`snapshot.rs:1096`, 2 s timeout,
  failure silently ignored) → `helpers.js:554`. Pure-parallel reads corrupt ref identity.

### 3.2 Relay TabLane (authority)

In `browse-relay` state (`relay.rs`), add per-`(link/driver key, numeric TabId)` lanes:

- `Read` (shared): pure snapshot capture, find, outline, `wait_for`, screenshot.
- `Write` (exclusive per tab): all mutations — navigate, click/fill/type/press,
  eval (arbitrary JS can mutate; classify Write until proven read-only per call),
  snapshot **with ref commit**.
- `Exclusive` (per link): handoff start, dialog answer, demonstrate, `tabs close`
  with `Scope::All` (today: `mcp_order.rs:52` modes preserved as the classification seed).

Rules:
- Acquired in `serve.rs` after chosen→numeric resolution (`serve.rs:803-835`), held
  across the tool future, released on completion/cancel. `execute` host calls acquire
  per host call inside `run_async` (`host.rs:891`) — never for a whole script
  (scripts legitimately span tabs; holding would recreate AB-BA deadlock risk that
  `lib.rs state_slot` already carefully avoids by dropping before re-locking).
- Lock order is absolute: **link-exclusive > tab lane > frame/world locks**
  (`world_lock`, `reattach_lock` in `browse-cdp/src/lib.rs` stay innermost).
  Multi-tab tools acquire in ascending TabId order or one-at-a-time without holding.
- Fairness: FIFO writer preference (no reader starvation of a queued click).
- Semantics preserved in 1a: numeric waits to call deadline; chosen-id keeps today's
  fail-fast busy behavior (`serve.rs:867`) but now *instrumented*. 1b (after alias
  learning proves out) makes chosen queue like numeric; gate on busy-error rate in
  the `contention` section.
- Lane wait exceeding deadline → `tab busy` error naming queue position; never a hang.

### 3.3 Proxy alias learning (contention reducer, not authority)

In `browse/src/mcp.rs` response handling, bounded extraction (top-level `tab` +
`tabs[]` numeric ids only): when a call named exactly one chosen id, record
`chosen→numeric`. Invalidate that chosen's mapping on any `tabs close` result, on a
tab-gone error naming it, and on proxy restart. Unknown mapping ⇒ alias `true`
(today's safe fallback). The proxy's `mode()` table (`mcp_order.rs:52`) otherwise
stands: Hold default, Start for handoff (non-cancel)/demonstrate, dialog exempt.

### 3.4 Ref registry v2 (makes reads pure)

- Capture becomes pure: entries carry ordinal + fingerprint (tag/role/name/path —
  naming logic already in `js/naming.js`). **No `rememberRefs` during capture.**
- Mutating snapshot flow: pure capture (Read lane) → Rust builds ref table, epoch `E+1`
  → single `commitRefs(epoch, refs)` eval (Write lane, per frame) → result carries refs.
  Commit failure/timeout ⇒ additive `refsCommitted:false` + warning (replaces today's
  silent `let _ =` at `snapshot.rs:1096`).
- Find/pageInResults preview refs are epoch-bound: valid only against their epoch;
  acting on a stale epoch ⇒ existing stale-ref path (optionally fresh snapshot with
  `staleSnapshot` lab, `features.json`).
- `rememberRefs(refs, merge)` (`helpers.js:554`) is replaced by
  `commitRefs(epoch, refsByFrame)` with replace-per-frame semantics; resolve checks
  epoch + document generation + attachment (same triple `cached_helpers` uses,
  `page.rs:631-641`).

**Tests:** `snapshot_refs.rs`, `snapshot_find.rs`, `stale_snapshot.rs`,
`page_in_results.rs` extended (parallel pure reads leave registry byte-identical;
commit under concurrent click serializes); `mcp_order` unit tests (learn/invalidate);
new relay lane tests beside `lifecycle_tests.rs` (same-tab write/write serialize,
cross-tab overlap, execute cross-tab no-deadlock echoing `host.rs tests:746`
20-call Promise.all case).

**Flags:** `OPENCODE_BROWSER_LANES=off|v1`, `OPENCODE_BROWSER_REFS=v1|v2`.
**Gate 1:** `contention` section: cross-tab queue-wait ≈ 0 (structural), same-tab
overlap violations = 0, zero ref-corruption under parallel pure reads; existing
suites green. Blast radius: proxy + relay + snapshot — largest PR; split 1a lanes,
1b alias learning, 1c refs if review demands.

---

## 4. Phase 2 — In-page action transactions (largest per-action win)

Today a human-off click costs ~10 cross-process evals: resolve = `refResolve` +
`describe` (`target.rs:217,226`), actionability `checkStates` (`actions.rs:115,719`),
reach/scroll, hit retries (3×150 ms), press/release, aftermath `frameInfo` (2 s,
`aftermath.rs`). Resolve/locate live at `target.rs:217` / `actions.rs:55`.

### Design (isolated world, existing InjectedScript — no new selector engine)

Add to `helpers.js` (installed via existing `helpers()`/`cached_helpers`, `page.rs:582,631`):

- `planPoint(spec, options)` → one eval returning compact JSON:
  `{serial, label, point, states, violations[], hit:{ok, top}, rect}` — resolve +
  describe + checkStates + geometry + `elementFromPoint` stack scan, reusing
  InjectedScript internals exactly as `call_element("checkStates", …)` does today.
- `verifyHit(serial, point)` → one eval after the CDP mouse move: re-hit-test +
  document-generation check. Catches overlay-appears / element-moved races that a
  pure preflight cannot.
- Rust flow (`actions.rs locate`): plan (Read→Write lane held) → if violation is
  scroll-correctable, existing CDP/page scroll → replan within **existing** retry
  budgets (3×150 ms hit, `MOVE_WAIT`/`HIT_SYNC_WAIT` semantics unchanged) → CDP mouse
  events (human trajectory unchanged, `human.rs:107-128`) → verifyHit → press/release.
  Element identity across steps = existing `Element`/RemoteRef handles, never
  page-visible ids or attributes.
- Aftermath: batch `frameInfo` + dialog + url + generation into the verify/finalize
  eval where the frame allows; keep the 2 s timeout as backstop.

**Structural target (counted, not timed):** human-off click/fill/hover ≤ 4 page evals
pre+post excluding explicit waits, vs ~10 today. Human-on adds CDP mouse *events*
(trajectory steps), not evals — counters must show the split.

**Fallback:** `OPENCODE_BROWSER_TX_ACTIONS=off` restores legacy locate; legacy code
deleted only at Gate 2 + cleanup phase.
**Tests:** parity over `background_scroll_click.rs`, `cancelled_pointer.rs`,
`iframe_hints.rs`, `shadow_iframe.rs`, `scaled_iframe.rs`, `human_focus.rs`,
`oopif_scroll_click.rs`; new: element moves between plan and press (verifyHit catches),
overlay intercepts (retry/stale correctness), cross-origin frame plan.
**Gate 2:** evals/action counters hit target on `core`+`human`; zero parity regressions.

---

## 5. Phase 3 — Event-driven waits & settle

`wait_until` (`page.rs:526-543`) already does check→subscribe→`rx.changed()` with the
poll as cap. The tax is everywhere poll *is* the mechanism:

| Site | Today | Fix |
|---|---|---|
| Challenge detect | `sleep(1_000)` loop (`challenge.rs:263`), 15 s default/60 s cap (`challenge.rs:232`) | `wait_until` on dialog/title/url/mutation events; 1 s heartbeat fallback only; preserve "only `non-interactive` waits" semantics |
| Popup aftermath | `sleep(100)` ≤1.5 s (`aftermath.rs:246-248`) | Wake on tab/target events; predicate `popups ≥ events` via cheap local `popups_of` (`aftermath.rs:70`) |
| Nav aftermath | `wait_until(…, 100ms, …)` (`aftermath.rs:123,149`) | Event wake; 100 ms→heartbeat 250 ms fallback, counters prove wakes |
| Settle frames | ≤8 frames sequential 1 s/frame (`snapshot.rs:25,29`) | Parallel frame probes, shared deadline (`join_all` pattern from `refresh_titles`, `tools.rs:258-296`) |
| Settle quiet | QUIET 120 ms (`settle.rs:19`), probe loop (`settle.rs:73-107`) | Keep algorithm; DOM-quiet source becomes helpers epoch events over the driver bus (`settle.rs:155 wait_dom_quiet`) with poll fallback only where events unavailable (ffext) |
| Prelude waits | `sleep(100)` loops (`prelude.js:653,669,682`) | Host async wait ops routed to `page.wait_until` primitives; VM `sleep` only for explicit `waitForTimeout` |
| WebMCP scan | sequential frames × 5 s (`webmcp.rs:21`) | `join_all` parallel per frame under one global deadline; caps/`omitted` retained |

Missed-wakeup discipline everywhere: predicate checked before subscribing and after
every wake; generation change cancels waiters. `waitForFunction` still evaluates in
page between wakes (eval count unchanged; VM churn and latency variance drop).

**Gate 3:** `waits` section poll-wake counters ≈ heartbeat-only; 20-round ABBA with
zero missed-wakeup flakes; `wait_for_frames.rs` and navigation suites green.

---

## 6. Phase 4 — Snapshot / token v2

Failure mode is truncation, not bloat: plain text is *discarded* with only a note
(`capture.js:1421` region: "visible text blocks not shown"), aria hard-cuts at
100k chars (`snapshot.rs:1194` `MAX_ARIA_CHARS`), `pageInResults` sits Labs-off
(`outline.rs:24` 300 ms budget, `:28` 3,000-char cap; lab in `features.json`).

- **Modes (additive schema):** `outline` (landmarks/headings/links + counts),
  `region` (viewport + interactive-priority, the new default after gate),
  `full` (legacy behavior), `text` (main-content plain text — stops discarding it).
  Result gains `{snapshotId, epoch, counts, truncation:{omittedItems, omittedChars, reason}}`.
- **Structural truncation** replaces the blind char cut: subtree cost = chars;
  drop lowest-priority (depth-first, text before interactive) until under budget;
  100k cap remains as backstop only.
- **Graduate `pageInResults`**: lab gate removed at Gate 4; its 300 ms/3,000-char
  budgets become settings. Refs from §3.4 (epoch-bound) make outline refs actionable.
- `maxItems` semantics (`snapshot.rs:128`, default 80 clamp 200) retained; find
  still searches all candidates (`snapshot.rs:30,814`) before capping.

**Tests:** `snapshot_*` suite + harness `snapshot` section (chars/items per fixture,
dense fixture must drop materially vs Phase 0 baseline by ABBA median ratio — relative,
machine-local), ref validity after truncated snapshots.
**Gate 4:** token/char budgets met on fixtures; no ref regressions; `features.json`
regenerated clean.

---

## 7. Phase 5 — Transport & payload diet

**Proxy client** (`browse/src/relay.rs:80 ensure`, `:345 send_at`, `:358 authorized`;
`browse/src/http.rs:27 request`, `:41` new TCP 2 s, `:46 Connection: close`):

- Pooled blocking client: one keep-alive connection, cached `/version` answer and
  token (reload on mtime/len change of the token file; the chmod-600 hard-link race
  in `secrets::relay_token` runs on load only, never per request).
- `ensure()` becomes cold-path only (first call / after failure). Warm calls = 0 probes
  (counter-verified). Retry law unchanged: never retry a non-GET that may have been
  delivered; reconnect-retry only when failure precedes header write; 401 ⇒ one token
  refresh; 503 `relay-starting` backoff retained (`relay.rs:358-395`).

**Relay server:** HTTP/1.1 keep-alive responses; `MAX_BODY` 16 MiB (`serve.rs:36`)
unchanged, but oversize upload/screenshot calls answer with a path-hint error instead
of a dead end (upload cap is 50 MiB at `upload.rs:25` — the 16 MiB wall is the real limit).

**Screenshots:** inline only under a byte threshold; else save-to-path return
(existing `path` arg). PNG default (`screenshot.rs:278`), jpeg/webp q80 (`:195`),
labels viewport-PNG-only constraint retained. Binary WS frames
(`Outbound` today is `Text|Ping`, `ws.rs:32-35`) are a **spike after counters** —
new variant + SW ArrayBuffer parse, gated on measured relay byte-copy cost.

**First-frame payload:** 478,653 B assembled payload (helpers 75,225 + capture 67,218
+ naming 10,597 + injected 325,613) is `OnceLock`-assembled (`scripts.rs`) and cached
per world/generation/attachment (`page.rs:631-641`) — cost is world-install, not per-eval.
Diet = install `injected-script.js` lazily only when exotic Playwright selectors need
it (keep the ffext `parse_install_injected_frame_seq` special case intact,
`browse-ffext/src/eval.rs:166`). No speculative prewarm until `first` section justifies it.

**Gate 5:** `proxy` section warm probes = 0/100 calls; `first` section bytes counter
down with lazy injected; restart/discovery behavior unchanged
(`foreign_relay.rs`, `mcp_protocol.rs` green — reconnect waits in
`browse-relay/src/browser.rs` are preserved unless separately justified).

---

## 8. Phase 6 — `execute` correctness (small, independent, do early)

- `unroute()` must throw like `route()` (`prelude.js:743-744`); audit `context.route`
  (`:845`) and siblings for resolve-lies.
- `waitForURL`: plain string = whole-URL equality via corrected `url_matches`
  (`navigation.rs:692`); `waitForNavigation`: resolve on generation change even for
  same-URL, **throw** on timeout (`prelude.js:644-670`). Fork-owned semantics (§0).
- Durable execute = spike only (§9). Keep `CPU_SLICE=2s` (`engine.rs:20`), compile
  slots 4 (`host.rs:26`), inflight 16 (`host.rs:24`); instrument, don't tune blind.

**Gate 6:** `browse-script` tests incl. new semantics cases; no behavior change elsewhere.

---

## 9. Spikes (timeboxed; promotion requires harness evidence)

### 9.1 Durable `execute` (psychoscript suspend-to-bytes)
Pin verified (`browse-script/Cargo.toml:21`); suspend/resume exists upstream, unused here.
**Non-idempotency is the blocker:** replaying a click/fill with the same `call.key` is
unsafe. Spike rule: resume allowed only at boundaries where every completed host call is
journaled and the pending op is read-only (snapshot/eval-read/query class); a pending
mutating op with unknown outcome ⇒ resume refuses with an "ambiguous" error. Snapshot
keyed by (engine build, prelude hash, source hash); state ≤1 MiB / result ≤100k chars
caps preserved. Promote only if a relay-restart test passes end-to-end.

### 9.2 Network leaning: DNR first, Fetch never blanket
No `Fetch.`/`declarativeNetRequest` exists in tree today; extension `webRequest` is
observe-only (`net-quiet.ts:87-98`). Fetch pauses *every* request pending
continue/fail/fulfill — guardrails (`guardrails.rs`) have no Fetch surface at all.
Spike order: (1) bundled static DNR ruleset, extension-owned, relay may only select
ruleset IDs (never agent-supplied patterns — DNR bypasses guardrails mediation);
verify tab-scoping support in target Chrome, else browser-wide + explicit settings
toggle, default off; (2) challenge-critical scripts must be excluded (detection depends
on them loading). `Fetch` mock, if ever, is an explicit per-call tool built on (1)'s
data. Gate: `/slow-third-party` fixture win + breakage sample set clean.
**Status:** mechanism landed — lab `netBlock` (extension scope, default off), bundled ruleset `noise` (8 tracker domains), optional `declarativeNetRequest` permission requested on enable and returned on disable; browser-wide while on (DNR has no per-tab scoping, the plan's fallback). Promotion gate still needs local measurement (tracker-heavy page load/settle with the lab on vs off) + a breakage pass.

### 9.3 Offscreen WS — rejected unless evidence flips
`offscreen` is used solely for clipboard (`setup-prompt-menu.ts:43`, optional perm
`manifest.json:40-44`). Offscreen documents live under Chrome's reason/lifecycle
constraints tied to the SW; the socket is not the bottleneck (dispatch/lanes are, §3).
No spike scheduled; revisit only if Phase 0 counters indict SW suspension specifically.

---

## 10. Variant track — managed-profile direct CDP (decision-gated)

Donor is real: conformance `cdp+ws` driver, `--remote-debugging-port=0` + temp
`--user-data-dir` (`launch.rs:328`). No `--remote-debugging-pipe` exists in product
code — pipe is new transport work, and Chrome 136+ ignores port **and** pipe on the
default profile. `/drivers/connect` is BiDi-only (`drivers.rs:1106-1108`).

**Gate D1 (product decision, before any spend):** accept a managed/CfT profile
(logged-out, no default-profile cookies/extensions)? If yes: port the donor behind a
driver feature in `browse-cdp`, extension path remains reference implementation.
If no: track closed permanently; fork-rate limits are Phase 2/3/5's job.

---

## 11. Phase 8 — Scope deletions (product decisions, sequenced last, never bundled with speed)

| Decision | Default | If cut: sequence & evidence |
|---|---|---|
| Firefox/BiDi (`browse-bidi`, `browse-ffext`, `firefox-ext/`, ~13.4k lines) | Keep | Separate phase: remove ffext route (`protocol.json` ffext path), BiDi allowance at `drivers.rs:1106`, shared `browse-page` ffext special-cases (`eval.rs:166`); conformance BiDi donor decision first. Zero per-call speed claim — scope only. |
| Updater / pairing ECDH (`handshake.ts:311,330`; `handshake.rs:240-254`) | Keep | Connect-time cost ≈ 0; cut only under loopback-only fork decision (Gate D3) with install-UX replacement. Security-scope call, not performance. |
| Focus/grouping choreography | Keep plumbing, tune defaults | §3 lanes first; then `keepVisible` default policy per call class (background batch vs interactive). Mechanism is end-to-end tested (`presentation.rs:628+`, `lifecycle_tests.rs`) — deleting it is a behavior regression, not an optimization. |
| Solid UI | Keep | Unrelated to tool-call latency. |

**Cleanup phase (final):** delete legacy locate path, v1 refs, proxy per-call probe
code, heartbeat polls that counters proved dead; remove phase flags; docs/`README`
refresh. One PR, mechanical, after two green ABBA rounds per gate.

---

## 12. Verification matrix (every phase)

- Rust: `cargo test --manifest-path rust/Cargo.toml` (workspace); per-crate during dev
  (`browse-page`, `browse-relay`, `browse`, `browse-script`, `browse-cdp`).
- TS: `bun run typecheck`, `bun test ./test` (includes `file-size.test.ts`).
- Perf: `bun stress/perf/run.ts --sections <phase sections> --compare <base-bin>
  [--compare-ext <base-dist>] --strict` after Gate 0.
- Generated: `bun run gen:protocol` diff must be exactly the intended schema/feature delta.
- Review checklist per PR: counters updated or justified · fallback flag present ·
  lock-order respected · no new sleeps in hot paths · results additive-only schema ·
  harness section named in PR description with ABBA verdict.

## 13. Risk register

| Risk | Where | Mitigation |
|---|---|---|
| Ref corruption via parallel reads | §3.4 | Pure capture has no registry write path at all (structural, not disciplined); parallel-read regression test |
| AB-BA deadlock via lanes + execute | §3.2 | Lanes per host call only; ascending-TabId rule; existing `state_slot` drop pattern audited (`lib.rs`) |
| Missed wakeup in event waits | §5 | Check-before-subscribe loop (existing `page.rs:533` pattern); heartbeat fallback; 20-round flake gate |
| Transaction staleness (move between plan/press) | §4 | `verifyHit` post-move; generation checks; legacy retry budgets preserved |
| Token-cache staleness after relay restart | §7 | Invalidate on any IO/401 failure; mtime check; `foreign_relay.rs` coverage |
| DNR breaks pages / challenge detection | §9.2 | Default off; ruleset-ID-only control; breakage set; spike gate |
| Durable-execute replay of mutation | §9.1 | Read-only-boundary rule; journal; ambiguous-error refusal |
| Lazy injected breaks exotic selectors | §7 | Fallback installs on demand; selector parity tests; ffext special case retained |

## 14. Execution order (critical path bold)

```
0 Harness ──> 1 Lanes/Refs ──> 2 Tx actions ──> 4 Snapshot v2 ──> Cleanup
     │            │                │
     ├─> 5 Transport (parallel)    └─> 3 Waits (3a challenge/popup/webmcp quick wins
     ├─> 6 Prelude fixes (parallel)      can start right after Gate 0)
     └─> 9 Spikes (gated) · 10 Variant (D1) · 11 Deletions (D2/D3) — last, separate
```

**Definition of done for the fork (v1):** Gates 0–6 passed with `--strict` ABBA on the
target machine; structural budgets (evals/action, poll wakes, warm probes/call,
snapshot chars on dense fixture, cross-tab queue wait) at target; legacy paths deleted;
D1/D2/D3 decisions recorded. Anything claiming more than that without new counter
evidence is marketing, not engineering.
