# Transcript scroll performance

The first optimization replaces full Markdown-cache resets with LRU eviction.
Each UI thread retains at most 64 bodies and 8 MiB of estimated owned data
(source strings, parsed containers and their string capacities). Allocator
metadata and Rc overhead are excluded. Elements may retain evicted bodies until
their frame ends, so this is not a process-memory cap. Bodies larger than the
budget are parsed normally but not retained. Text and load generation must both
match for a hit; same-length edits cannot reuse stale parses.

## Collecting timings

Quit the existing app, then launch a build containing this change from a terminal.
For the installed macOS release bundle:

```sh
ORBIT_SCROLL_TIMING=1 '/Applications/Orbit Pi.app/Contents/MacOS/orbit-pi' 2> /tmp/orbit-scroll.log
```

For a Windows executable, set `$env:ORBIT_SCROLL_TIMING = '1'` in PowerShell
before launching it. The flag is read once, defaults off, and requires a restart
to change. Normal launches bypass the timing wrapper.

Use the same saved conversation, window width, font and zoom on both platforms.
After generation stops, scroll upward through history, revisit the same region,
then enter a long reply containing code or tables. Keep these captures separate.
Move enough to collect at least 120 list paints for an ordinary sample batch.
The background logger emits `[orbit:scroll]` after 120 received samples, when it
receives a sample taking at least 50 ms, or after one second without a new sample.
A short final batch is therefore emitted after scrolling stops (allow a second
before quitting). Delivery can be delayed by a slow output destination.
Samples include all transcript list paints, not only wheel-triggered frames;
all measured windows in the process share the worker and its batch.

The UI uses a nonblocking, 256-sample queue. Aggregation, formatting and stderr
writes run on the worker. If output stalls and the queue fills, new samples are
dropped rather than making the UI wait. `dropped_samples` reports losses since
the preceding output attempt; it is not specific to the printed batch. Any
nonzero loss means the percentiles may be biased, so repeat with a faster output
destination. An output error stops the worker; restart after fixing the output
destination. The app does not wait for logs at shutdown, so pending samples may
be lost on exit.

- `elapsed_ms_p50`, `elapsed_ms_p95`, `elapsed_ms_p99`, `elapsed_ms_max`:
  sum of list prepaint and paint-preparation **elapsed** durations, measured with
  `Instant`. These replace the misleading `cpu_ms_*` names. Time descheduled
  within those calls is included; these are not thread CPU-time counters.
  Other UI, time between the two calls, input queue latency, GPU execution,
  presentation and log output are excluded.
  Percentiles use nearest rank on each received batch; a single-sample batch
  has the same value for every percentile. Do not average batch percentiles
  into a session percentile.
- `over_8_3ms`, `over_16_7ms`: counts strictly exceeding 8,300 and 16,700
  microseconds, respectively, using unrounded durations. These are fixed
  diagnostic thresholds, not an automatic measurement of display refresh rate.
  `over_50ms` retains its existing meaning: durations **at least** 50 ms.
- `prepaint_ms_sum`: list layout/prepaint, including platform text shaping
  on cache misses, overdraw measurement and row construction.
- `paint_ms_sum`: list CPU paint preparation, including uncached glyph work.
- `build_ms_sum`: row element construction, nested inside prepaint.
- `parse_ms_sum`: Markdown parsing and cache insertion on misses, nested
  inside row construction. Do not add these nested timings to prepaint.
- `rows`, `cache_hits`, `cache_misses`, `parsed_bytes`: work within measured
  list prepaint calls. No text, paths or session identifiers are logged.

## Matching an individual spike to a trace

Each received sample strictly exceeding 16.7 ms also emits an
`[orbit:scroll-frame]` line, without waiting for the batch. This does not reset
the batch: the existing 120-sample / 50-ms / idle flush rules still apply.

The line contains `elapsed_ms`, `prepaint_ms`, `paint_ms`, `build_ms`, `parse_ms`,
and row/cache counters **from that same list paint**. Build and parse times are
nested measurements; do not add them to prepaint. The batch's dominant stage
does not identify the dominant stage of its longest sample.

`prepaint_start_us` and `paint_start_us` are captured from the UI thread's
monotonic clock at the start of each stage, relative to diagnostics activation.
They are not worker write times, so output delays do not shift the timestamps.
The worker writes one `[orbit:scroll-clock]` line containing the PID and
`origin_unix_ms` (an approximate wall-clock anchor, or `unavailable`). Adding
`prepaint_start_us / 1000` to the anchor approximates the sample's wall time.
The two clocks are sampled sequentially; this is approximate alignment, not
an Instruments signpost or a shared OS-monotonic epoch. Wall-clock adjustments
after activation can affect alignment, but never the measured durations.

Record the same run with Instruments. Around a matching spike, distinguish
time actually executing layout/shaping/allocation from time the main thread
was descheduled or waiting. GPU and presentation stalls require their own
trace; the list measurements alone cannot identify them. If `dropped_samples`
is nonzero, a spike's detail may also have been dropped.

At 60 Hz the entire application has 16.7 ms per frame; at 120 Hz it has 8.3 ms.
The list is only part of that budget. Logging can perturb later frames; compare
the visible behavior once more with diagnostics disabled. For a macOS stall
without a list elapsed-time spike, use Instruments to inspect main-thread scheduling,
CoreText, GPU execution and presentation instead of inferring from these numbers.

## Limits and next steps

GPUI's default test platform uses `NoopTextSystem`. Its timings are not a
Windows or macOS rendering benchmark. Cache tests verify eviction and content
correctness, not real-device smoothness.

This change does not retain GPUI text layouts across distant frames and does
not split messages into virtualized blocks. First-entry spikes on very long
messages may remain. Use device measurements to decide those follow-up changes;
also check selection, copying, find navigation, folding and tail following.
