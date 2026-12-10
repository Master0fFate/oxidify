# Windows footprint: release metadata and measurement gaps

This is a release-asset comparison, not a measurement of a changed build.
The table lists GitHub API-reported asset sizes and digests. A separate local
download verification is described below. The ytm-rs and Oxidify versions
and their features are not equivalent.

## Windows x86-64 release assets

| Asset | Bytes | SHA-256 from release API |
| --- | ---: | --- |
| ytm-rs v0.4.1 `ytm-rs-setup-0.4.1.exe` | 14,582,130 | `382085615cb47c4024e6c5901e743e1fd26c3fdd91b12f17120be0079f8c5767` |
| Oxidify v1.2.4 `oxidify-v1.2.4-x86_64-pc-windows-msvc-setup.exe` | 57,049,723 | `b9d4cbd07bd78ac2ca6b8fc30d897e4c588c97e76e6ba00d35cb3bfa59f9660e` |
| ytm-rs v0.4.1 `ytm-rs-portable-0.4.1.zip` | 18,048,233 | `d9037360a31173259c5f64288aeef622b579d9f9fa2dc930a5b1ecdb55d830b2` |
| Oxidify v1.2.4 `oxidify-v1.2.4-x86_64-pc-windows-msvc.zip` | 35,488,131 | `f35a718504b1420d4a30c68795894e5c5f9bac0afcf8a13fed2e67f414f86894` |

Sources: [ytm-rs v0.4.1 release API](https://api.github.com/repos/grapedjuice/ytm-rs/releases/tags/v0.4.1), [Oxidify v1.2.4 release API](https://api.github.com/repos/Master0fFate/oxidify/releases/tags/v1.2.4).
The installer assets differ by 42,467,593 bytes and the ZIPs by 17,439,898
bytes. They are compressed containers with different contents and packaging,
not attribution of any individual component.

The conductor reports downloading all four published assets to throwaway paths
and verifying each SHA-256 against its API digest. In the published ytm-rs
ZIP, `ytm-rs.exe` is 45,314,048 bytes uncompressed and 18,026,058 bytes
compressed; the archive also contains `portable.txt`, a readme and a license.
In the published Oxidify ZIP, `oxidify.exe` is 51,571,712 bytes uncompressed
and 35,471,489 bytes compressed; it also contains README, license and notices,
but no standalone private Node or yt-dlp. The setup files' hashes were
verified; they were not unpacked or installed. ZIP member compressed sizes
are not a breakdown of the setup files.

Oxidify's Windows installer includes a private Node.js executable and its
license. `third_party/node/stage.py` pins Node v24.23.0, verifies the x64
archive SHA-256 `7f8cb5585b380e593928948c25f94dedea987f5f5a8d51fbbf3b2a1511cc8772`,
and extracts `node.exe` and `LICENSE`; `packaging/windows/oxidify.iss`
includes both. Their extracted byte lengths and contribution under Inno's
solid compression have **not** been attributed. In particular, do not
subtract the ZIP size from the installer size and call the result Node.

The official pinned yt-dlp 2026.12.06 Windows x64 `yt-dlp.exe` is reported
as 23,634,477 bytes with SHA-256
`ac8abef21e2c2a6a341cff7969b05497aad40390b22beb5ab1bd1cdcf8792df5`
by the [yt-dlp release API](https://api.github.com/repos/yt-dlp/yt-dlp/releases/tags/2026.12.06),
matching `third_party/yt-dlp/manifest`. This is not a local download receipt.

## Candidate and verification plan

At the original receipt baseline, `src/alternate/bundle.rs` hashes the
in-memory payload, writes a temporary file, re-reads it, and hashes that file
against the same pin. That is two full SHA-256 passes plus a file re-read;
operation count alone does not establish a meaningful latency bottleneck.
A possible change is to retain both payload and installed-file verification
when reusing an existing file, but rely on the fresh temp-file digest against
the pin before replacement when staging anew, while preserving cleanup, the
locked-file fallback and failure behavior. This requires review
and measured before/after evidence; no optimization is claimed here.

For a defensible run, identify the exact baseline and changed binaries by
path, byte count and SHA-256, verify the pinned yt-dlp before use, and use
an isolated disposable Windows user or VM. Check install path, per-user
uninstall registration, Start Menu and application data before and after.
The installer has a fixed AppId and uninstall key, so redirecting its install
directory alone does not isolate a primary installation. Do not run it
against one. Retain the private Node runtime, notices, license and pin.

Distinguish a fresh application profile from a genuinely cold OS file cache:
record how the latter was established, or label it uncontrolled. Compare
repeated fresh-profile and warm runs with the same binaries, input and host;
record sample counts, distributions and conditions. Capture process working
set, private bytes and CPU over a specified interval, and time to first audio
separately by playback mode only where a suitable account, track and output
are available. A no-credentials demo cannot substantiate first-audio claims.
Record exact tool versions, environment and raw artifacts, and do not treat
pre-existing unsigned package artifacts as proof of the changed build.

The original edit-only session obtained no local executable, installer,
runtime, staging benchmark, Node payload, process-cache, memory, CPU or audio
measurement. No installer was run, binary downloaded, build or test executed,
or user profile accessed in that session. Windows 10 x64 build 19044 and Inno
Setup 7 were its requested test environment, not independently verified there.

## Separate local release baseline

The conductor reports local artifacts from baseline commit
`a36ff60a5b3fb34950a8dc902fe6da25210e7004`: executable 52,052,480 bytes;
NanaZip ZIP 35,716,826 bytes; Inno Setup 7 installer 57,231,578 bytes;
pinned Node executable 91,011,912 bytes and license 160,555 bytes. The Node
archive pins were verified, and `node --permission` with stdin and a sanitized
PATH reported `v24.23.0` and `x64`. These are local baseline observations,
not the API asset figures above and not evidence of installed size. No install,
clean launch or first-PCM measurement was reported.

## Follow-up: bounded-buffer file verification

A separate local follow-up retained both SHA-256 passes and changed only the
file verification pass to read in 128 KiB chunks rather than allocate the entire
file. This applies to the staged temp and existing-file checks; the pinned
in-memory digest, sidecar checks, sync attempt, replacement and locked-file
fallback remain. An error reading the temp now also removes it best-effort.
No digest check is skipped. This is a bounded transient allocation improvement,
not a demonstrated startup or installed-footprint improvement.

The official x64 payload already present in the parent worktree was independently
read locally: 23,634,477 bytes, SHA-256
`ac8abef21e2c2a6a341cff7969b05497aad40390b22beb5ab1bd1cdcf8792df5`,
matching the manifest. On Windows 10 IoT Enterprise LTSC 19044 x64, PowerShell
7.6.10 and .NET 10.0.15, a disposable no-profile script compared one
`ReadAllBytes` plus SHA-256 pass with one `FileStream` plus incremental SHA-256
pass using a 131,072-byte buffer. Every result matched that digest. After two
warm-up pairs, 12 measured pairs alternated order; GC was requested before each
run, and file-cache state was uncontrolled, not cold. Wall-clock medians were
20.80 ms (range 20.19–21.43) and 16.66 ms (range 16.39–21.04), respectively.
Current-thread managed allocations were 23,647,608–23,648,128 bytes versus
374,664–374,904 bytes, including PowerShell and .NET overhead. Both methods
read and hash the same full file; neither measurement includes extraction,
sync or the embedded-payload hash.

These are .NET microbenchmark results, not Rust or app timings; different
hash implementations, caching, antivirus and machine load can change the
result. They do not measure process working set or private bytes. No application
or installer was launched, no Cargo build or test was run for this follow-up,
and no runtime/offline behavior was exercised. The private Node packaging is
unchanged. A coordinated release build and isolated end-to-end verification
remain necessary before claiming runtime or deployment improvements.

## Offline Windows process sample

This is a **procedure**, not a result. It needs an already available Windows
binary built with the `demo` feature; it neither installs nor switches an app.
The simulated demo is an app-native process workload, not a release footprint
measurement, a real clean-profile first run, or evidence of provider access or
sound. Do not compare it as though it were a production release executable.
The separate live clean-profile checklist is in
[`getting-started.md`](../../docs/_guide/getting-started.md#check-the-first-run-in-a-scratch-vm).

Use a disposable Windows VM, a scratch OS user and no personal credentials.
Disconnect its network before sampling. Set aside the binary and a scratch
folder in the VM beforehand; record binary path, size, SHA-256, commit, feature
flags, Windows build, PowerShell version, RAM, logical CPU count, VM resources,
power plan and security software. Hash before preparing the cold snapshot: even
reading a binary can warm caches. Keep configuration, desktop, display size,
background load and offline state fixed. Do not launch any other Oxidify
instance. For reproducible input, the script resets
`demo-local-playlists.json` to the JSON array `[]` for every run; it uses an
app-created temporary profile plus this scratch playlist store. It does not
exercise a real import. Avoid plain `--demo`, which does not isolate normal
application directories.

For genuinely cold *guest* OS file-cache samples, start each run from a
powered-off disposable VM snapshot prepared after setup, boot to the same idle
state without reading or running the test binary and launch once; record
host/storage cache and VM snapshot conditions, which may remain warm or
uncontrolled. A fresh profile,
relaunch, reboot alone or an unsupported cache-clearing command is not proof
of a cold cache. If this setup is unavailable, label the cache uncontrolled.
For warm samples, use the same boot and binary after a completed launch, quit
fully and repeat. Keep cold and warm runs separate; collect at least five of
each where feasible and retain every sample, failures included. Randomize
baseline/changed run order across comparable independent VM trials; don't
claim cold for runs without a restored prepared snapshot.

Run the following in Windows PowerShell, replacing the three paths/label with
scratch values. `cold-01`, `warm-01`, etc. must be unique. The output folder
must already exist. Check that the exact executable supports these demo flags;
if it exits early, retain the partial CSV and note the failure. No elevation
is needed. Inspect the window while sampling but do not interact with it.

```powershell
$exe = 'C:\scratch\oxidify-demo.exe'
$profile = 'C:\scratch\demo-profile'
$outDir = 'C:\scratch\measurements'
$label = 'warm-01'
if (Get-Process -Name 'oxidify*' -ErrorAction SilentlyContinue) {
    throw 'Quit all Oxidify processes, including tray processes, first.'
}
New-Item -ItemType Directory -Force -Path $profile | Out-Null
[IO.File]::WriteAllText((Join-Path $profile 'demo-local-playlists.json'), '[]',
    [Text.UTF8Encoding]::new($false))
$csv = Join-Path $outDir "$label.csv"
if (Test-Path $csv) { throw 'Choose a new sample label.' }
$clock = [Diagnostics.Stopwatch]::StartNew()
$p = Start-Process -FilePath $exe -ArgumentList @('--demo-local', '--demo-local-profile', ('"' + $profile + '"')) -PassThru
$prevTime = 0.0
$prevCpu = 0.0
$windowMs = $null
$rows = @()
for ($i = 1; $i -le 30; $i++) {
    Start-Sleep -Seconds 1
    $proc = Get-Process -Id $p.Id -ErrorAction SilentlyContinue
    if (-not $proc) { Write-Warning 'Process exited early'; break }
    $elapsed = $clock.Elapsed.TotalSeconds
    if ($null -eq $windowMs -and $proc.MainWindowHandle -ne 0) {
        $windowMs = [math]::Round($elapsed * 1000)
    }
    $cpu = [double]$proc.CPU
    $rows += [pscustomobject]@{
        elapsed_s = [math]::Round($elapsed, 3)
        working_set_bytes = $proc.WorkingSet64
        private_bytes = $proc.PrivateMemorySize64
        cpu_percent_of_machine = [math]::Round(100 * ($cpu - $prevCpu) / (($elapsed - $prevTime) * [Environment]::ProcessorCount), 2)
        first_window_observed_ms = $windowMs
    }
    $prevTime = $elapsed
    $prevCpu = $cpu
}
if ($rows.Count) { $rows | Export-Csv -NoTypeInformation -Path $csv }
else { Write-Warning 'No samples captured; record this failed run.' }
Write-Host "PID $($p.Id); quit Oxidify fully before the next run."
```

The first observed window handle is polled at roughly one-second intervals,
not a precise readiness or first-render timestamp. Working set and private
bytes are process snapshots, not installed or peak footprint. CPU is process
CPU-time delta divided by elapsed time and logical processor count; the first
interval includes startup and can exceed 100% due to timing/measurement skew.
These numbers exclude child processes, so record any separately if relevant.
After 30 seconds, quit via the app including the tray, confirm the PID exited,
and reset the fixture for the next run. Report raw CSVs, sample count, median
and range, timeouts, conditions and exact identities; don't publish private
paths or logs without review.

For release footprint, separately identify and measure the actual release
binary and package using the isolation and installer cautions above. Do not
infer release size or startup from this demo. First audible audio is a separate,
networked, entitled playback experiment: use an authorized account and track,
record the playback mode and output device, and correlate the play-request log
timestamp with WASAPI loopback capture of the first audible PCM (including a
clock/offset check and the capture's silence threshold). UI state or a demo
is not an audible-audio measurement; without loopback/log correlation or the
necessary entitlement, report first audio as unmeasured.
