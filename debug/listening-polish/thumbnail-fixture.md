# Opt-in thumbnail fixture

This is a local HTTP workload and fixture delivery check, **not an app thumbnail
readiness benchmark**. It makes no production changes and never contacts an
upstream service. The measurement and acceptance protocol remains
[`thumbnail-protocol.md`](thumbnail-protocol.md); that document's missing
signals and gates still apply.

## Requirements and fixture contents

Use Python 3 and Pillow with JPEG support; the following smoke used Python
3.14.2 and Pillow 12.0.0. Install dependencies in a lab environment in advance,
then disconnect it. Check with `python -c "import PIL; print(PIL.__version__)"`.
The script does not install or download anything. The generator produces:

- `profile/demo-local-playlists.json`: 160 ordered tracks, with distinct IDs
  `lab00000000`–`lab00000119`, then the first 20 repeated, then failing IDs
  `lab00000140`–`lab00000159`. The selected candidate supplies each image URL.
- `images/`: 120 opaque 128×128 JPEGs with deterministic high-contrast,
  ID-dependent patterns. A repeated ID uses exactly the same bytes and URL.
- `manifest.json`: row order, failure IDs, Pillow version, SHA-256 for the
  playlist and every JPEG. Preserve this alongside the original files. Image
  hashes are the authority when comparing machines or encoder versions.

Only `GET /vi/<known-id>/hqdefault.jpg` is accepted: success is 200 with a
150 ms delay, failure is 503, and all other GET routes are 404. There is no
forwarding or upstream fallback. The server binds only IPv4 loopback, uses
concurrent request threads, and writes JSON Lines containing only synthetic ID
(or null for a rejected route), status, monotonic arrival/completion nanoseconds,
and whether the response write completed. No headers or raw paths are logged.
A completed socket write is not proof of receipt or rendering by the app. A
client disconnect can also prevent a complete response. Stop the server only
after requests finish so their events are captured.

## Exact offline smoke (PowerShell, repository root)

Choose a new disposable path, never a real profile. Generation refuses an
existing directory; logs are opened exclusively and cannot overwrite a file.

```powershell
python debug/listening-polish/thumbnail-fixture.py generate debug/listening-polish/thumbnail-fixture-data
python debug/listening-polish/thumbnail-fixture.py smoke debug/listening-polish/thumbnail-fixture-data --log debug/listening-polish/thumbnail-fixture-data/smoke.jsonl
```

The smoke starts an ephemeral loopback server and makes two concurrent real GETs
for the same JPEG, checks both response bodies and hashes against the manifest,
checks that each took at least 130 ms, and checks one 503 and one 404. It prints
client elapsed times, then shuts down. Its 130 ms lower bound tolerates timing
measurement granularity; it is not an upper latency bound. The fixture log is
also available for inspection. Use a fresh `--log` name for each run.

For an external client, start the HTTP server in a separate terminal:

```powershell
python debug/listening-polish/thumbnail-fixture.py serve debug/listening-polish/thumbnail-fixture-data --port 8765 --log debug/listening-polish/thumbnail-fixture-data/server.jsonl
```

It runs until Ctrl+C. For example, from a second terminal,
`curl.exe -o NUL -w "%{http_code} %{time_total}`n" http://127.0.0.1:8765/vi/lab00000000/hqdefault.jpg`
should show 200 and roughly 0.15 seconds. The failure URL replaces the ID with
`lab00000140`. Keep logs and the manifest for each independent run.

## App routing is an explicit prerequisite

The server is plain HTTP and **does not intercept** the app's HTTPS requests to
`i.ytimg.com`. This checkout does not provide an app routing hook or isolated
DNS/TLS infrastructure. The stationary receipt below used a separate throwaway
loopback TLS proxy; it is not the checked-in HTTP server and is not a complete
protocol comparison. Without a verified, fail-closed loopback route that
maintains TLS validation, an app comparison is **not runnable**. Do not edit the
host machine's hosts file or trust store, disable TLS validation, connect to the
internet, or use a real profile to work around that. For a valid comparison,
arrange the protocol's disposable VM DNS/TLS endpoint or an equivalent opt-in
route for **every** compared build, verify the hostname, certificate validation
and loopback termination, and preserve the routing evidence. A plain HTTP smoke
is not this verification.

After routing is verified, use a fresh disposable profile copy per process and
preserve the untouched fixture data and hashes. For example, with a pre-created
empty disposable directory `$profileDir` and a verified executable path in
`$baselineDemoExe`:

```powershell
Copy-Item debug/listening-polish/thumbnail-fixture-data/profile/demo-local-playlists.json $profileDir
& $baselineDemoExe --demo-local --demo-local-profile $profileDir
```

Verify the baseline binary hash, demo behavior and build options as described
in the protocol; open `Thumbnail fixture 160` and verify row order and images.
Use `--demo-local` for the candidate too; never run the normal profile. The
app can rewrite its profile file, so keep it separate from the generator's
verified source. The HTTP smoke below did not run an app or upstream; the
separate stationary app receipt follows it.

## Collecting comparable app evidence

Fix 1280×800 device pixels at 100% scaling and execute the exact scroll/dwell
sequence and conditions in `thumbnail-protocol.md`. Add a timestamped,
repeatable input driver that records actual viewport row entry/exit, not merely
scheduled events. Capture lossless frames and use a validated frame-presentation
timestamp source or OS frame trace, synchronized to the input/viewport clock;
record the clock mapping, capture drops, window geometry and any uncertainty.
For each visible row occurrence, match its distinctive fixture JPEG to the
first *presented* frame and calculate elapsed time from actual viewport entry.
Mark unresolved rows at two seconds censored, and keep failure placeholders
separate. Frame timing without validated presentation timestamps, and viewport
entry inferred solely from intended scroll inputs, are missing evidence, not
measurements. Server monotonic events can be used for request counts and
in-flight analysis, but require a validated clock mapping before correlating
with other clock domains; server completion alone is never display time.

Use the identical playlist, image hashes, server settings, routing, geometry,
scroll driver, capture and cold/warm conditions for baseline, candidate and any
upstream comparison. Run the protocol's paired trials and retain the original
playlist, manifest, executable hashes, input/viewport/frame/fixture logs and
clock mapping. Upstream must actually load this same fixture by an independently
verified equivalent route and expose equivalent measurement signals; otherwise
report `upstream: not runnable` or the missing signals, not an inferred result.
In particular, demo's temporary cache does not by itself establish the
warm-disk condition. No performance gate passes without its required evidence.

## Smoke receipt

One local offline loopback smoke was run using Python 3.14.2 and Pillow 12.0.0.
Playlist SHA-256 was
`e656890aeecab3bb0bce900f4be84ab746c4c5135eee6fc7dd981394b433ac19`.
Two concurrent duplicate requests returned 200 and identical JPEG SHA-256
`a2c8f9ff843e767ba0a830cb9024211c55651548a5bd78943244ee4a963bd237`;
client elapsed times were 152.225 ms and 151.974 ms. The failure returned 503
in 16.386 ms and the unknown route 404 in 15.300 ms. Four fixture events
recorded completed writes. These are one-run HTTP fixture timings, not app
viewport, presentation, readiness, or upstream comparison results.

## Stationary native app receipt

Priya Narang (fictional graphics performance test engineer) records one
stationary synthetic-thumbnail run per build, not a protocol performance
trial. The prior receipt reported Windows x64 debug demo binaries for baseline
`a36ff60a5b3fb34950a8dc902fe6da25210e7004` and candidate
`1b0fd6b25cc498d92c5dcb9917ba701e5eace644`, with respective executable
SHA-256 values
`f9a7fb3c2c953376fb37a094d50e08da2fcc4f04b52074ffbd3d72254afb7bf1` and
`c682c2b50aa7d683569f71d86d3d4e92d9b20ce2cf82f384d4a9c2da9e4bcad8`.
This is the original smoke's reported provenance, not independently established
provenance for the currently retained unversioned captures and logs. A later
verified build script copied the `b099f96` candidate to `candidate-demo.exe`,
and those artifacts postdate that copy. Their exact candidate attribution is
unconfirmed; the later copy alone does not prove which candidate produced them.
The reported fixture playlist SHA-256 was
`e656890aeecab3bb0bce900f4be84ab746c4c5135eee6fc7dd981394b433ac19`.

A throwaway local Python harness generated an ephemeral CA and a leaf for
`i.ytimg.com`, ran a concurrent loopback TLS proxy with no upstream forwarding,
and supplied the CA via per-process `SSL_CERT_FILE`. Per-process proxy
variables, including `HTTPS_PROXY`, pointed to that proxy; it accepted only
`CONNECT i.ytimg.com:443` and synthetic fixture GET paths. No hosts or system
trust-store edits were used. The proxy had no upstream forwarding, but this
alone does not prove the app had no other route. The stub served the generated
JPEGs with an intentional 150 ms delay. The scratch harness and raw
request-event JSON were local, throwaway artifacts, not a checked-in
reproducible harness or a durable evidence archive. A future run
must independently establish and verify the same fail-closed routing and TLS
validation; this receipt is not a general isolation certification.

The reported launches used `--demo-local --demo-local-profile <fixture-profile>`,
`--demo-page imported-playlist:990001`, `--demo-shot <png>`, and
`--demo-shot-delay 1600`, with isolated per-process temporary app directories.
The harness reused the synthetic profile; unlike the protocol's recommended
fresh profile copies, it did not establish independent profile state. Both processes reportedly
exited 0. The retained unversioned PNGs were 1240 × 800 and showed six matching
fixture JPEG IDs, one partly clipped; their identical SHA-256 was
`4f5b775188aebd3a017b4d8c0e0dc758de14d3f3b8f790e2481cc9c03e73cd14`.
Review of those retained screenshots and event logs found six distinct GETs
for the baseline-labeled capture versus eight for the candidate-labeled
capture, with peak in-flight counts of six versus eight and no repeated GETs.
The exact candidate behind those captures and counts is unconfirmed as noted
above. Two of the candidate-labeled capture's eight IDs were never visible in
its center capture; this does not establish their behavior outside it. The
duplicate-row stress section was not exercised. The deliberately controlled
150 ms server delay is not a presentation or first-visible latency metric.

This single static capture establishes neither scrolling nor warm-disk behavior,
upstream performance, or confirmed first-visible latency. It has no presented
frame timestamps, viewport-entry record, admission instrumentation, paired
trials, or acceptance-gate result. The protocol's missing signals and gates
remain unchanged.

## Bounded follow-up: fixture and routing controls, no comparison

Priya Narang (the existing fictional graphics-performance persona) made a
bounded follow-up attempt against baseline
`a36ff60a5b3fb34950a8dc902fe6da25210e7004` and candidate
`b099f969ccfcab93a920cb4ac1a0914ab2966b8b`. Supplied Windows debug demo binary
SHA-256 values were respectively
`f9a7fb3c2c953376fb37a094d50e08da2fcc4f04b52074ffbd3d72254afb7bf1`
and `ccffa57b92b30c4cb160e530dc1a0ac24b1ac1c05c7ef185a76b5bba8e6b43b1`.
The supplied baseline script and earlier receipt identify its build; the
candidate's `verified-gates.sh` and `verified.out` identify the candidate
commit and successful demo build. These are supplied receipts, not an
independent reproducible rebuild. No build was run here.

The prior synthetic profile had been rewritten: its current playlist hash was
`c9546434eda8ac7cbec271244801deb8e7ceab32e32f3acf0fea7281d3d7b3bb`,
not the manifest's `e656890aeecab3bb0bce900f4be84ab746c4c5135eee6fc7dd981394b433ac19`.
Independent verification found matching manifests and 120/120 matching JPEG
hashes in each tree. Regeneration with the same Pillow 12.0.0 produced the
original playlist hash. A new local HTTP smoke returned two 200 responses with
matching bodies/hashes and passed delay checks, plus a 503 and a 404.
This is **fixture delivery, not app latency**; server timings were not
presented-frame or decode measurements.

Independent local-only **Python client** controls exercised a loopback proxy
with no upstream forwarding: an unexpected CONNECT destination returned 403;
the allowed hostname and test CA returned 200 with the expected JPEG hash;
an untrusted CA and a wrong hostname failed verification with errors 20 and
62 respectively. Python 3.14's strict verifier rejected the prior scratch
harness's certificate with error 85 because the leaf lacked an Authority Key
Identifier; a new strict-compatible ephemeral certificate allowed the positive
control and both negative controls to run. This says nothing by itself about
either binary's TLS behavior or the original receipt's Rust TLS validation.
The controls did not run an app, establish app destination coverage, or prove
that a direct connection or proxy fallback was blocked. Historical source at
both revisions contains a fallback HTTP client if proxy-client construction fails; the
presence of that fallback does not prove it was exercised. A proxy environment
variable and a deny-by-default proxy are not an OS-level egress boundary.

No suitably verified process-wide offline boundary was available in this
attempt. To avoid possible live traffic, neither demo binary was launched and
no desktop/window capture was made. Consequently there is **no valid
before/after pair**, per-binary certificate or denied-proxy test, starvation or
cache reuse measurement, scroll, warm-texture or verified warm-disk trial, or
acceptance-gate pass. Upstream remains not runnable. No profile, hosts file,
machine trust store or production code was changed. To continue, first provide
a verified disposable boundary denying all non-loopback egress, independently
check both apps' TLS and denied-proxy behavior, then run controlled viewport and
cache conditions under the protocol; missing signals must remain unmeasured.

Preserved local artifacts are at
`C:/kanban/oxidify-artifacts/listening-polish-priya-20261210/`: the regenerated
fixture and manifest, fixture smoke events, copied supplied scripts and
receipts, hashes, original rewritten synthetic playlist, proxy control source,
first failed strict-certificate attempt and corrected-control results. The
original scratch tree remains at
`C:/Users/fate/AppData/Local/Temp/oxidify-polish.K3j0ni/`. Ephemeral test keys
in the artifact folder are laboratory-only and are not installed as trust roots.

## Follow-up: per-executable firewall boundary failed its negative control

Priya Narang continued the same receipt at workspace base
`eae8a73cc7fbc1dce692ca6b7043dad493894ffe`, using unique scratch copies of the
same supplied binaries identified above and a scratch copy of Python. The
binary hashes of the copies matched the preceding receipt. No builds were run.
After containment testing failed, neither Oxidify executable was launched.
The only active test clients were Python controls and
their only destinations were local/private listeners.

With elevated PowerShell, temporary outbound Block rules scoped by exact program
path were created separately for each copy, intended to cover non-loopback IPv4
and IPv6, including IPv4-mapped addresses. All six rules appeared enabled in
ActiveStore, with direction Outbound, action Block, profile Any, and the
intended program and address filters. BFE and mpssvc were running; the
ActiveStore profiles were enabled and allowed local firewall rules. Presence
in ActiveStore is not itself proof of enforcement.

The copied Python client reached a listener in the already installed WSL2
Ubuntu instance (initially stopped) before and **while** its block rules were
present: IPv4, IPv4-mapped IPv6 (with `IPV6_V6ONLY=0`), and IPv6 link-local
all returned `ok` in both phases. An unruled Python executable also succeeded
on all three paths while the rules were present. The first mapped-address
attempt failed with Windows error 10049 even before the rules, and was rerun
with the socket option. An independent process-identity check confirmed the
copied executable path for that control.

A separate Windows own-host listener test used the original, unruled Python
before rule creation, the copied Python while the rules were present, and the
original Python again for `unrestricted-after`, still before rule removal. Both
127.0.0.1 and the own-host address returned `ok` in all three phases. That
own-host path may be local/loopback and cannot diagnose non-local enforcement.
The WSL results are a failed negative control for those paths, not proof of why
the rules did not block them or of behavior on other interfaces.
No external address was contacted.

Both scripts removed their uniquely named rules in `finally`; independent
post-test ActiveStore queries found zero matching rules. The scripts attempted
to terminate the listeners, but the WSL wrapper PID does not verify guest
process exit. No hosts, trust store, global firewall profile, unrelated rule, or
credential profile was edited. Starting the pre-existing WSL distribution was a
lab control only; no optional feature was installed or enabled. The failure
means this environment did **not** establish a suitable per-app offline
boundary, so app TLS, scroll, window captures, network/cache reuse, and cold or
warm trials remain unmeasured. There is no new paired result or gate pass. A
controlled VM or another independently proven non-loopback egress boundary is
still needed before sending app traffic; do not treat ActiveStore rule
presence as that proof.

Raw scripts, rule/filter snapshots, before/during controls, cleanup receipts,
identity check, and copied executable hashes are under
`C:/kanban/oxidify-artifacts/listening-polish-priya-20261210/firewall-attempt/`.
In particular, `firewall-control.json`, `firewall-wsl-control-first.json`,
`firewall-wsl-control.json`, and `policy-after.json` retain the observations.
This follow-up does not retroactively validate the prior stationary run's
routing or establish that its app had a fail-closed boundary.
