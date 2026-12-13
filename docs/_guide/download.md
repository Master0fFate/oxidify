---
title: Downloads (unsupported)
description: Unsupported Oxidify packages for macOS, Windows, and Linux, with historical installation instructions.
nav_order: 1
---

{% include discontinued.md %}

{% assign v = site.oxidify_version %}
{% assign releases = 'https://github.com/Master0fFate/oxidify/releases' %}
{% assign base = releases | append: '/download/v' | append: v %}
{% assign package = base | append: '/oxidify-v' | append: v %}
{% assign macos = package | append: '-macos-universal.dmg' %}
{% assign windows_x64 = package | append: '-x86_64-pc-windows-msvc-setup.exe' %}
{% assign windows_arm64 = package | append: '-aarch64-pc-windows-msvc-setup.exe' %}
{% assign linux_x64 = package | append: '-x86_64-unknown-linux-gnu.tar.gz' %}
{% assign linux_arm64 = package | append: '-aarch64-unknown-linux-gnu.tar.gz' %}
{% assign getting_started = '/getting-started/' | relative_url %}

<link rel="stylesheet" href="{{ '/assets/css/download.css' | relative_url }}">

<div class="oxidify-download" markdown="1">

<div class="download-intro">
  <div class="download-release">
    <img src="{{ '/assets/images/logo.svg' | relative_url }}" width="40" height="40" alt="">
    <span>Unsupported release <strong>v{{ v }}</strong></span>
  </div>
  <h1>Download Oxidify</h1>
  <p>These packages receive no further fixes or technical support.</p>
</div>

<div class="download-platforms" role="group" aria-label="Download packages">
  <div class="download-platform">
    <a class="download-notes" href="#macos" aria-label="macOS installation notes">
      <strong>macOS</strong><span>Disk image · .dmg</span>
    </a>
    <div class="download-files">
      <a class="download-file no-icon" href="{{ macos }}" aria-label="Download macOS Universal disk image (.dmg)">Universal</a>
    </div>
  </div>
  <div class="download-platform">
    <a class="download-notes" href="#windows" aria-label="Windows installation notes">
      <strong>Windows</strong><span>Installer · .exe</span>
    </a>
    <div class="download-files">
      <a class="download-file no-icon" href="{{ windows_x64 }}" aria-label="Download Windows x64 installer (.exe), for most PCs"><span>x64 <small>Most PCs</small></span></a>
      <a class="download-file no-icon" href="{{ windows_arm64 }}" aria-label="Download Windows ARM64 installer (.exe)">ARM64</a>
    </div>
  </div>
  <div class="download-platform">
    <a class="download-notes" href="#linux" aria-label="Linux installation notes">
      <strong>Linux</strong><span>Archive · .tar.gz</span>
    </a>
    <div class="download-files">
      <a class="download-file no-icon" href="{{ linux_x64 }}" aria-label="Download Linux x86_64 archive (.tar.gz), requires glibc 2.43 or newer">x86_64 · glibc 2.43+</a>
      <a class="download-file no-icon" href="{{ linux_arm64 }}" aria-label="Download Linux ARM64 archive (.tar.gz)">ARM64</a>
    </div>
  </div>
</div>

<div class="download-tools">
  <a href="{{ base }}/checksums.txt">SHA-256 checksums</a>
  <a href="{{ releases }}">All releases</a>
  <a href="#portable-zip">Windows portable ZIP</a>
  <a href="#update-from-oxidify">In-app updates</a>
</div>

## macOS

One disk image for Apple Silicon and Intel. Open it and drag **Oxidify** to **Applications**.

<div class="download-options">
  <a class="no-icon" href="{{ macos }}">Download for macOS <span>Universal · .dmg</span></a>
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

Windows installers from v1.2.1 onward include Node.js for YouTube playback.
Setup installs it offline alongside Oxidify without changing PATH.

<div class="download-options">
  <a class="no-icon" href="{{ windows_x64 }}">Windows x64 installer <span>.exe</span></a>
  <a class="no-icon" href="{{ windows_arm64 }}">Windows ARM64 installer <span>.exe</span></a>
</div>

[Set up your first playlist]({{ getting_started }}#listen-without-connecting-spotify) after installing.

### Portable ZIP

Unpack the ZIP and run `oxidify.exe`. Portable installs update manually
and do not include the JavaScript runtime.

<div class="download-options">
  <a class="no-icon" href="{{ package }}-x86_64-pc-windows-msvc.zip">Windows x64 portable <span>.zip</span></a>
  <a class="no-icon" href="{{ package }}-aarch64-pc-windows-msvc.zip">Windows ARM64 portable <span>.zip</span></a>
</div>

## Linux

The v1.2.6 **x86_64** package requires glibc 2.43 or newer. Check with
`getconf GNU_LIBC_VERSION`. On older systems, [build from source]({{ getting_started }}#build-from-source)
using your distribution’s libraries. Avoid replacing the system C library manually.

Unpack the archive under your home directory. You can link to `oxidify` from a
folder on your PATH; keep the original extracted folder intact for in-app updates.

<div class="download-options">
  <a class="no-icon" href="{{ linux_x64 }}">Linux x86_64 archive <span>.tar.gz</span></a>
  <a class="no-icon" href="{{ linux_arm64 }}">Linux ARM64 archive <span>.tar.gz</span></a>
</div>

To add Oxidify to your launcher, copy the desktop entry and icon from the
bundled `packaging/` directory. Runtime needs include ALSA, PulseAudio or
PipeWire, Wayland or X11, WebKitGTK 4.1, GTK 3, and D-Bus.

## Update from Oxidify

The updater checks GitHub for published releases. No further releases are planned. You can turn off automatic checks in Settings.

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
