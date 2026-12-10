# Local-playlist thumbnail run sheet

Status: **fixture runnable; stationary native app smoke reported; protocol
comparison not run**. The fixture, HTTP smoke and bounded app receipt are in
[`thumbnail-fixture.md`](thumbnail-fixture.md); neither smoke is an app
performance benchmark. A throwaway per-process loopback TLS proxy supplied the
stationary runs; it is not checked in and must be independently verified for
future comparisons. The comparison gates remain closed pending the required
routing evidence, truly preserved disposable cache for warm-disk trials, and
presented-frame evidence. This checkout also lacks an automated scroll driver
and frame-timestamp collector. Protocol measurements below are **missing**, not
zero or a pass. Do not compare live Spotify/YouTube traffic or a real profile.

## Isolation and inputs

Use one offline lab machine, the same display, DPI, refresh rate, GPU driver,
power mode, window geometry and release build options for every run. Disable
external network access at the lab boundary. Never sign in or use a personal
profile. Demo local mode creates an isolated temporary app directory; inspect
the actual cache directory before each run. `--demo-local-profile` persists
only the synthetic playlist file, not the artwork cache across launches.

Compare baseline `a36ff60a5b3fb34950a8dc902fe6da25210e7004` with the candidate
commit. Build both with the same Rust toolchain and `demo` feature after the
project vendor/build prerequisites are satisfied. Record full commit IDs,
toolchain, build command, executable hashes and build output; verify any
supplied binary's provenance, build options and behavior before use. The
stationary receipt reports candidate and executable hashes for that limited
run, but the retained unversioned captures and logs cannot independently
confirm its exact candidate attribution. It does not establish a release-build
comparison. Native upstream v0.4.1 (`80eeda1f15c36b89aff089f733b30c46d5a43419`)
and upstream
main (`62004c8849cf848d731b4202a05223dd3770c794`) are reference identities,
not measured results. If a native upstream binary and equivalent fixture path
cannot be run, report `upstream: not runnable`; do not substitute a different
workload. Upstream is GPL-3.0-only and Oxidify is MIT; do not copy code.

The fixture must contain 160 ordered synthetic local playlist tracks with
valid 11-character video IDs. IDs 0–119 are distinct, rows 120–139 repeat IDs
0–19, and rows 140–159 use distinct IDs reserved for failures. Give each
successful ID a deterministic distinct opaque square JPEG, with high-contrast
ID-dependent pixels, so a captured frame can identify it unambiguously. Save
the exact playlist JSON and image hashes as part of the receipt. Each failure
ID returns HTTP 503; successful requests return the same JPEG bytes after a
fixed 150 ms delay. Log monotonic arrival/completion times, status and synthetic
ID only, never headers, credentials, or raw user data.

A lab-only fixture server must bind loopback, serve those exact assets, have no
upstream fallback, and reject every other route. The real application generates
`https://i.ytimg.com/vi/<id>/hqdefault.jpg`, so a plain HTTP loopback server
alone cannot supply this fixture. Use a disposable isolated VM with a
controlled DNS/TLS endpoint for that hostname and a test-only trust root, or
an equivalent explicitly opt-in test routing hook in **both** builds. Verify
TLS validation is active, all thumbnail connections terminate at the fixture,
and any unexpected destination fails closed. A process-scoped HTTPS proxy and
ephemeral CA may provide an equivalent route if these properties are verified;
the separate stationary receipt describes one such throwaway setup, not a
reusable checked-in harness. Remove the test trust root and routing with the
VM or process. Do not modify real machine trust or hosts files, weaken
production TLS, or permit network access. Record fixture server version,
configuration, asset manifest and routing verification. Without these, stop:
there is no valid protocol comparison.

The demo fixture can be loaded via a separately created disposable
`--demo-local-profile` directory containing `demo-local-playlists.json` in
the format accepted by that build. Confirm the same synthetic playlist and
order in each build; never reuse an actual settings directory. Launch with
`--demo-local --demo-local-profile <disposable-directory>` and open the same
playlist. The temporary per-launch app directory means a real warm-disk run
requires a lab-only cache-directory preservation mechanism (identical for both
builds); do not call a same-process repeat a warm-disk run.

## Implementation checkpoints

Implement and verify these as independent lab-only pieces before collecting
comparison trials; retain their source, configuration and receipts with the
results. Use the same mechanisms in every compared build.

1. Run the existing fixture smoke and retain its manifest and log. Establish
   the isolated, fail-closed HTTPS route described above, then demonstrate that
   the app reaches the fixture with certificate validation enabled and that
   an unexpected destination fails. A direct HTTP smoke is not this check.
2. Provide an explicitly disposable artwork-cache location that survives a
   process restart, without changing the normal profile. Record its resolved
   path, prepopulation and restart evidence; verify cache hits and absence of
   fixture requests for the successful IDs in the warm-disk condition.
3. Build a repeatable input/viewport recorder and a lossless capture or OS trace
   with validated presentation timestamps. Record actual row entry and exit,
   input and present times, clock mapping, capture drops and geometry. Verify
   image identity against the manifest and mark unresolved occurrences censored.
4. Add opt-in admission instrumentation for URL identity and monotonic time;
   fixture request logs alone cannot establish admission timing. Preserve raw
   events, then implement the per-trial aggregation and paired comparisons
   below, rejecting trials with missing required evidence rather than filling
   gaps with zeroes.

If a checkpoint cannot be verified, report the affected condition or gate as
unmeasured; do not bypass isolation or infer presentation from server logs.

## Measurement procedure

Use a repeatable, timestamped input driver and lossless window capture. Fix
window size to 1280 × 800 device pixels at 100% scale. Establish that rows and
images are visible at that width. After opening the playlist, start at row 1;
use the same recorded scroll events and timings on both binaries: after a
2-second dwell, scroll down two rows, dwell 500 ms, repeat 20 times, reverse
for ten two-row steps, then jump to row 100 and immediately back to row 1.
Record actual viewport and monotonic timestamps, not only intended inputs.
Exclude startup before opening the playlist from scroll measurements, but
report its initial visible-art latency separately. Fixture timestamps alone
are not frame-presentation evidence: capture actual displayed frames and
associate input/viewport entry with the first presented frame showing the
correct JPEG. An image is visible only when its row and image area intersect
the viewport; do not count request completion as display. Record every newly
visible row occurrence, including repeated URLs and failures, and mark a row
unresolved at 2 seconds as censored, not zero. Capture frame-present timestamps
through an OS frame trace or validated capture timestamp source; if unavailable,
report frame metrics missing rather than deriving them from request logs.

For each candidate/baseline pair, run at least 10 independent trials per
condition, alternating order AB then BA. Keep the fixture and input sequence
identical. Conditions:

1. **Cold memory + disk:** stop the process, delete only the verified disposable
   artwork cache, start with a fresh process, confirm cache empty and fixture
   receives requests. Preserve log proving both.
2. **Warm disk, cold memory/texture:** prepopulate the disposable disk cache via
   the same fixture, stop the process, preserve the cache and restart into the
   exact same playlist/position with fresh egui context. Confirm prepopulated
   entries are read and successful IDs cause no fixture request. If the demo
   temp directory cannot be preserved, report this condition missing.
3. **Warm texture:** in one process, visit the entire sequence, then immediately
   replay it without closing or clearing anything. Verify textures are retained;
   if eviction or a restart occurred, invalidate that trial.
4. **Failures and duplicates:** execute the same sequence including rows 120–159
   in a separately recorded continuation, compare one in-flight request per
   URL and bounded retries with fixture logs. A failure placeholder is not a
   successful image. Record all 503s, duplicate coalescing, and retries.

For each trial report successful newly-visible occurrences, censored occurrences,
median and p95 time from first visibility to correct presented texture, p95 and
p99 frame interval during scrolling, initial visible-art median/p95, request
count, peak in-flight fixture requests and requests for URLs never visible in
the run. Save raw frame/input/fixture logs and aggregate by trial; publish the
paired per-trial deltas and medians across trials, not only the best trial.
Record viewport transitions and prefetch admission times if instrumented;
otherwise prefetch admission and abandoned work are missing. Record failures,
missing data, process exits, dropped frames in capture, and deviations.

## Gates

A performance claim needs at least 10 valid paired trials per condition and no
missing input, visible-frame or fixture evidence for that condition. In the
cold scroll condition, candidate median across paired trials must reduce both
median visible latency by at least 10% **and** 20 ms, and p95 by at least 10%
**and** 30 ms; compare actual positive differences, not percentages of zero.
No condition may worsen median visible latency by more than both 10% and 10 ms,
or p95 by more than both 10% and 20 ms. Candidate p95 and p99 presented frame
intervals may not increase by more than both 10% and 2 ms. Censored successful
rows may not increase; failure rows must remain placeholders and retry counts
must not exceed baseline plus one per unique failing ID. Duplicate in-flight
requests must not increase. During a stable viewport, at most four distinct
nearby URLs are admitted by this integration; fast motion must not admit a
batch before 120 ms of a stable row range. Verify the last two requirements
with admission instrumentation, not server timing alone. Any missing required
signal makes its gate **unmeasured**, not passed. These thresholds are proposed
acceptance criteria, not results or a guarantee of perceptible speedup.
