# Contributing to Oxidify

> **Archived guidelines.** Development has ended. We no longer accept issues
> or pull requests. The original process below is preserved for forks.

Oxidify is deliberately small, native, and focused: a fast desktop player
for the music in your Spotify account, with an optional alternate local
playback mode for accounts that cannot use Spotify Connect. A contribution
is a good fit when it makes that experience better without turning the
project into a browser, a grab-bag of fallbacks, or a second product.

## Before opening an issue

Search the open and closed issues first. For a bug, use the bug form and
include the requested log and exact reproduction steps. A report that cannot
be reproduced and contains no useful diagnostics may be closed until that
information is available.

For a feature, explain the user problem rather than only naming a feature.
Large changes should be discussed in an issue before code is written.

Some boundaries are fixed:

- Spotify playback through librespot requires Spotify Premium. Accounts
  without confirmed Premium are routed to alternate local playback.
- Alternate playback plays third-party matches, not Spotify audio. It is
  the listener's responsibility to run it lawfully under the terms of their
  account and of the providers they configure. Oxidify does not promise
  anyone's approval, and Spotify Lossless and DRM circumvention remain out
  of scope.
- Spotify tokens are never sent to alternate providers.

Issues that are duplicates, outside these boundaries, or contain no
actionable problem may be closed with a short explanation. That is scope
management, not a judgement on the person who opened them.

## Design principles

1. **Native and fast.** Startup time, idle work, memory use, and binary size
   are product features. Keep the UI thread free of network and disk waits.
2. **Focused.** Prefer a complete, coherent workflow over a collection of
   settings, modes, and speculative features.
3. **Cross-platform by default.** Linux, macOS, and Windows are supported
   products. Platform-specific code must be isolated and the other targets
   must keep compiling.
4. **Small dependency surface.** Reuse the standard library and existing
   crates where practical. A new dependency needs a concrete benefit worth
   its build time, binary size, maintenance, and security cost.
5. **Visible failure, private data.** Errors should be actionable, rate limits
   should be respected, and credentials must never appear in logs. Network
   behaviour belongs in the documentation.

## Pull requests

Keep each pull request to one coherent change. Explain why the change belongs
in Oxidify, what behaviour changed, and how you verified it. Avoid unrelated
formatting, drive-by refactors, generated prose, and large mechanical rewrites.

Every pull request is held to the same standard whether it was written by a
person, generated with an AI tool, or both. The author is responsible for
understanding every line and for responding to review with specific technical
reasoning.

Code changes should include tests for behaviour that can regress. UI changes
should include before/after screenshots or a short recording and should use
demo mode where possible. User-visible behaviour, settings, files, or network
access must be documented in the same pull request.

Install `cargo-gc` to reuse recent build artifacts and reclaim older ones
as you build and test. Run the same checks CI runs before submitting.

```sh
cargo install --locked cargo-gc --version 0.2.0
cargo fmt --all --check
cargo gc clippy --locked --all-targets -- -D warnings
cargo gc clippy --locked --all-targets --all-features -- -D warnings
cargo gc test --locked --all-targets
cargo gc test --locked --all-targets --all-features
cargo gc test --locked --all-features --doc
RUSTDOCFLAGS='-D warnings' cargo gc doc --locked --all-features --no-deps
```

Linux needs the development packages listed in the README; `nix develop`
provides the complete development environment. CI repeats the test suite on
Linux, macOS, and Windows. Passing CI is required, but does not replace review
for correctness, product fit, maintainability, or security.

## Repackage a Windows installer locally

When Rust sources or build inputs change, build from the same checkout and
keep its Cargo `target` directory (or use one stable, checkout-specific
`CARGO_TARGET_DIR`) rather than creating a temporary target per build. Use the
same target triple and release profile to let Cargo reuse unchanged work.
Check for a newer yt-dlp release and verify the vendored payload before every
new build, as described in [AGENTS.md](AGENTS.md). If only repackaging, skip
Cargo entirely.

Use Inno Setup 6.3 or later and an already verified release build. From the
repo root in PowerShell, point `$iscc` to your installed compiler and set the
paths to the exact `oxidify.exe` and staged Node directory you intend to
package. Match `$version` and `$arch` to that build (`x86_64` or `aarch64`);
nothing selects a binary or installs it for you.

```powershell
$iscc = 'C:\Program Files\Inno Setup 7\ISCC.exe'
$binary = 'C:\builds\verified\oxidify.exe'
$runtime = 'C:\builds\verified\oxidify-runtime'
$version = '1.2.4'
$arch = 'x86_64'
$output = Join-Path $PWD 'dist\local'
& $iscc /DFastLocal "/DVersion=$version" "/DArch=$arch" "/DBinary=$binary" `
    "/DRuntimeDir=$runtime" "/DOutputDir=$output" packaging\windows\oxidify.iss
if (-not $? -or $LASTEXITCODE -ne 0) { throw 'Installer packaging failed' }
```

Reuse the matching Node payload produced by `third_party/node/stage.py`.
If it isn't staged yet, use Python 3.11+ to run
`python third_party/node/stage.py --target "$arch-pc-windows-msvc" --output "$runtime"`
once before invoking ISCC, with `$runtime` set to a path that doesn't exist.
This verifies the pinned archive before extracting `node.exe` and
`node-LICENSE.txt`.

ISCC reports when it compresses files and writes the installer. `/DFastLocal`
uses solid `lzma2/fast` and writes the larger
`dist\local\oxidify-v<version>-<arch>-pc-windows-msvc-setup-local.exe`.
Don't ship it as a release asset or pick up an earlier output after a failed
compile. Omit the flag for the unchanged release name and solid `lzma2/max`.
Neither mode runs Cargo or downloads anything.

By contributing, you agree that your contribution is licensed under the
project's MIT License.
