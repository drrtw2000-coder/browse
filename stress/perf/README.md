# Browser perf benchmark

`run.ts` brings up an isolated stack (`stack.ts`: the relay on a random port with a temporary `OPENCODE_BROWSER_HOME`,
headless Chrome for Testing with the unpacked `dist/`) against a loopback fixture site (`fixtures.ts`), measures, and
tears every process group down. It never touches your own relay, browser or profile.

```sh
bun run build && (cd rust && cargo build --release -p browse)
bun stress/perf/run.ts                                   # all sections, results in $TMPDIR/browse-perf-results/<date>
bun stress/perf/run.ts --sections scale --scale 1,4      # just the concurrency curve, fewer agents
bun stress/perf/run.ts --compare /path/to/base/browse --compare-ext /path/to/base/dist --rounds 3
```

Sections: `core` (navigate → snapshot → fill → click → snapshot on a simple and a 2,000-element page, humanInput off),
`first` (first snapshot after navigate, and whether late-fetched content made it in), `tabs` (new-tab navigate), `eval`
and `scale` (N agents looping at once for N = 1, 4, 16, 32: loops/s, loop p50/p95/p99, relay CPU, errors, timeouts) —
the default set. Phase 0 sections (opt in with `--sections`): `proxy` (the shipped stdio MCP path end-to-end),
`human` (the humanInput-on loop), `contention` (cross-tab parallelism shape at N = 1, 4, 16), `snapshot` (per-shape chars/items/counters, plus the aria path on the iframe shapes, a nested-iframes shape, and the outline/region/text modes on dense + nested-iframes)
(chars/items/counters per page shape, incl. dense and iframe-heavy fixtures) and `waits` (self-clearing challenge,
popup tab, mutation-stream settle, slow third-party script).

Counters: with `OPENCODE_BROWSER_PERF=1` (the harness default; set `=0` to disable) the relay and the stdio proxy
emit one cumulative `[browse perf] {…}` JSON line per completed call on stderr — page-eval counts, wait wake kinds,
poll/sleep loop iterations, WS frames/bytes, and proxy ensure/probe/token/connect counts
(`rust/crates/browse-core/src/perf.rs`). Sections report positive deltas between snapshots as
`<section>.counters.<name>` metrics. A base binary without counters simply contributes no counter metrics.

`--compare` alternates base and head stacks (ABBA) and flags a loop or first-snapshot p50 more than 15% and 15 ms
slower, N=16 loops/s below 0.85× base, any error or timeout, and missed late content; report-only unless `--strict`.
Chrome is `BROWSE_PERF_CHROME` or the newest Playwright-cached Chromium. CI: `.github/workflows/perf.yml`.
