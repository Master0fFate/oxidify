# Windows footprint: release metadata and measurement gaps

This is a release-asset comparison, not a measurement of a changed build.
The numbers below are GitHub API-reported asset sizes and digests, not
locally downloaded or independently verified files. Spotifast is the
upstream formerly named Fastpotify (see `NOTICE`). These versions and their
features are not identical.

## Windows x86-64 release assets

| Asset | Bytes | SHA-256 from release API |
| --- | ---: | --- |
| Spotifast v0.18.0 `spotifast-v0.18.0-x86_64-pc-windows-msvc.msi` | 16,576,512 | `a1731c6378de74914f00cf92ab3db011a88487ef419adda2c4f8571e1227fd29` |
| Oxidify v1.2.4 `oxidify-v1.2.4-x86_64-pc-windows-msvc-setup.exe` | 57,049,723 | `b9d4cbd07bd78ac2ca6b8fc30d897e4c588c97e76e6ba00d35cb3bfa59f9660e` |
| Spotifast v0.18.0 `spotifast-v0.18.0-x86_64-pc-windows-msvc.zip` | 18,978,340 | `d0481dd01cb77f89d3333fb94074ce6237ab5c8af3c1574af462fd3a9f24f4d2` |
| Oxidify v1.2.4 `oxidify-v1.2.4-x86_64-pc-windows-msvc.zip` | 35,488,131 | `f35a718504b1420d4a30c68795894e5c5f9bac0afcf8a13fed2e67f414f86894` |

Sources: [Spotifast v0.18.0 release API](https://api.github.com/repos/crmne/spotifast/releases/tags/v0.18.0), [Oxidify v1.2.4 release API](https://api.github.com/repos/Master0fFate/oxidify/releases/tags/v1.2.4).
The installer assets differ by 40,473,211 bytes, but one is MSI and the
other Inno Setup; the ZIPs differ by 16,509,791 bytes. They are compressed
containers with different contents and packaging, not attribution of any
individual component.

Oxidify's Windows installer includes a private Node.js executable and its
license. `third_party/node/stage.py` pins Node v24.23.0, verifies the x64
archive SHA-256 `7f8cb5585b380e593928948c25f94dedea987f5f5a8d51fbbf3b2a1511cc8772`,
and extracts `node.exe` and `LICENSE`; `packaging/windows/oxidify.iss`
includes both. Their extracted byte lengths and contribution under Inno's
solid compression have **not** been measured here. In particular, do not
subtract the ZIP size from the installer size and call the result Node.

The official pinned yt-dlp 2026.12.06 Windows x64 `yt-dlp.exe` is reported
as 23,634,477 bytes with SHA-256
`ac8abef21e2c2a6a341cff7969b05497aad40390b22beb5ab1bd1cdcf8792df5`
by the [yt-dlp release API](https://api.github.com/repos/yt-dlp/yt-dlp/releases/tags/2026.12.06),
matching `third_party/yt-dlp/manifest`. This is not a local download receipt.

## Candidate and verification plan

In `src/alternate/bundle.rs`, a fresh extraction currently hashes the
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

No local baseline executable, installer, runtime, staging benchmark, Node
payload, process-cache, memory, CPU or audio measurement was obtained in
this edit-only session. No installer was run, binary downloaded, build or
test executed, or user profile accessed. Windows 10 x64 build 19044 and Inno
Setup 7 are the requested test environment, not independently verified here.
