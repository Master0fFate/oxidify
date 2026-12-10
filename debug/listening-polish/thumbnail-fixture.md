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
`i.ytimg.com`. This checkout supplies neither a routing hook nor the isolated
DNS/TLS infrastructure needed by the protocol. Without a verified, fail-closed
loopback route that maintains TLS validation, the app cannot consume this
fixture and app comparison is **not runnable**. Do not edit the host machine's
hosts file or trust store, disable TLS validation, connect to the internet, or
use a real profile to work around that. For a valid app run, arrange the
protocol's disposable VM DNS/TLS endpoint or an equivalent opt-in test hook in
**every** compared build, verify the hostname, certificate validation and
loopback termination, and preserve the routing evidence. A plain HTTP smoke is
not this verification.

After routing is verified, use a fresh disposable profile copy per process and
preserve the untouched fixture data and hashes. For example, with a pre-created
empty disposable directory `$profileDir`:

```powershell
Copy-Item debug/listening-polish/thumbnail-fixture-data/profile/demo-local-playlists.json $profileDir
& 'C:/Users/fate/AppData/Local/Temp/oxidify-polish.K3j0ni/a36ff60-demo.exe' --demo-local --demo-local-profile $profileDir
```

Verify the baseline binary hash, demo behavior and build options as described
in the protocol; open `Thumbnail fixture 160` and verify row order and images.
Use `--demo-local` for the candidate too; never run the normal profile. The
app can rewrite its profile file, so keep it separate from the generator's
verified source. No app, candidate or upstream was run for the smoke below.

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
