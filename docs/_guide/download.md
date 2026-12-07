---
title: Download
description: Get Oxidify for macOS, Windows, or Linux, with install instructions for each.
nav_order: 1
---

{% assign v = site.oxidify_version %}
{% assign base = "https://github.com/Master0fFate/oxidify/releases/download/v" | append: v %}
{% assign getting_started = '/getting-started/' | relative_url %}

<link rel="stylesheet" href="{{ '/assets/css/download.css' | relative_url }}">

<div class="oxidify-download" markdown="1">

<div class="download-intro">
  <h1>Download Oxidify</h1>
  <p>Get the desktop music player for macOS, Windows, or Linux.</p>
  <nav class="download-platforms" aria-label="Choose your platform">
    <a href="#macos">macOS</a>
    <a href="#windows">Windows</a>
    <a href="#linux">Linux</a>
  </nav>
  <div class="download-release">
    <strong>Current release: v{{ v }}</strong>
    <a href="{{ base }}/checksums.txt">SHA-256 checksums</a>
    <a href="https://github.com/Master0fFate/oxidify/releases">All releases</a>
  </div>
</div>

<p class="download-next"><a href="#update-from-oxidify">Already installed? Update from Oxidify</a></p>

## macOS

One disk image for Apple Silicon and Intel. Open it and drag **Oxidify** to **Applications**.

<div class="download-options">
  <a href="{{ base }}/oxidify-v{{ v }}-macos-universal.dmg">Download for macOS <span>Universal · .dmg</span></a>
</div>

### First open on macOS

This build is not notarized by Apple, so macOS can block it on first launch.
On macOS Sequoia and later, use **Privacy & Security** rather than right-clicking
**Open**. Only proceed if you trust the download and have
[verified its SHA-256 checksum]({{ base }}/checksums.txt).

1. Double-click **Oxidify** in Applications. If macOS says Apple cannot check
   it for malicious software, click **Done**, not **Move to Trash**.
2. Open **System Settings → Privacy & Security**.
3. Scroll to **Security**, find the message that Oxidify was blocked, and
   click **Open Anyway**.
4. Authenticate and confirm **Open Anyway**. Later launches work with a
   normal double-click.

## Windows

The installer adds Oxidify to the Start menu and needs no administrator
rights. Choose **x64** for most Intel and AMD PCs or **ARM64** for Windows on ARM.

Windows SmartScreen may warn about an unknown publisher when you run the
installer or the portable app. If you trust the download and have
[verified its SHA-256 checksum]({{ base }}/checksums.txt), choose
**More info → Run anyway**.

### Installer

<div class="download-options">
  <a href="{{ base }}/oxidify-v{{ v }}-x86_64-pc-windows-msvc-setup.exe">Windows x64 installer <span>.exe</span></a>
  <a href="{{ base }}/oxidify-v{{ v }}-aarch64-pc-windows-msvc-setup.exe">Windows ARM64 installer <span>.exe</span></a>
</div>

[Set up your first playlist]({{ getting_started }}#listen-without-connecting-spotify) after installing.

### Portable ZIP

Unpack the ZIP and run `oxidify.exe`. Portable installs update manually.

<div class="download-options download-options-secondary">
  <a href="{{ base }}/oxidify-v{{ v }}-x86_64-pc-windows-msvc.zip">Windows x64 portable <span>.zip</span></a>
  <a href="{{ base }}/oxidify-v{{ v }}-aarch64-pc-windows-msvc.zip">Windows ARM64 portable <span>.zip</span></a>
</div>

## Linux

Unpack the archive under your home directory. You can link to `oxidify` from a
folder on your PATH; keep the original extracted folder intact for in-app updates.

<div class="download-options">
  <a href="{{ base }}/oxidify-v{{ v }}-x86_64-unknown-linux-gnu.tar.gz">Linux x86_64 archive <span>.tar.gz</span></a>
  <a href="{{ base }}/oxidify-v{{ v }}-aarch64-unknown-linux-gnu.tar.gz">Linux ARM64 archive <span>.tar.gz</span></a>
</div>

To add Oxidify to your launcher, copy the desktop entry and icon from the
bundled `packaging/` directory. Runtime needs include ALSA, PulseAudio or
PipeWire, Wayland or X11, WebKitGTK 4.1, GTK 3, and D-Bus.

## Update from Oxidify

In-app updates work with the Windows installer, direct macOS installs in
`/Applications` or `~/Applications` that Oxidify can replace, and official Linux
archives kept in their original extracted folder under your home directory.
For portable or other manual installs, **Update available** opens the release page.
For package-manager installs, use your package manager.

On supported installs, click **Update available** in the top bar. Oxidify
downloads and checks the package in the background. On Linux and macOS it
also checks that the new copy can run before replacing the current one.
When it shows **Update ready**, quit from the tray menu or use your usual quit
shortcut. Closing a window to the tray leaves Oxidify running. Open Oxidify
again to use the new version.

If an older copy opens GitHub on a supported install, install the latest
package once to get the in-app updater.

## Getting started

[Open Getting Started]({{ getting_started }}#listen-without-connecting-spotify)
to import a playlist or connect Spotify. Prefer to compile it yourself?
[Build from source]({{ getting_started }}#build-from-source).

</div>
