---
title: Getting Started
description: Install Oxidify, import a playlist or sign in, and get started with playback.
nav_order: 2
---

{% include discontinued.md %}

## Install

Get the installer or archive for your platform from the
[Download page]({{ '/download/' | relative_url }}) or [build from source](#build-from-source).

## Listen without connecting Spotify

Under the first-run **Import and play here** heading, choose **Paste track
list** or **Import a YouTube playlist**. Later, use **Your Library → Import
playlists**. Connecting Spotify is optional for listening to saved imports.
Alternate local audio streams third-party recordings on this computer, not
Spotify audio or offline files. Without a connected Spotify app,
**Settings → Account** shows **Local**.

### Import a YouTube playlist

Choose **Import a YouTube playlist**. Paste public or unlisted YouTube or
YouTube Music playlist links, one per line. Use the playlist’s own link,
not a video link. No YouTube sign-in is needed to import. Oxidify keeps
recordings in order, skips entries YouTube reports as unavailable, and
plays the saved recordings without searching for substitutes. The playlist
uses its original cover if available, otherwise the first available
recording’s thumbnail. You can set your own cover.

### Paste tracks without signing in

Choose **Paste track list** on the first-run screen, or **Paste track list or
playlist links** from **Your Library → Import playlists**. In the Spotify
desktop app, open a playlist, click a song, and press Ctrl+A then Ctrl+C (Cmd+A then
Cmd+C on Mac) to copy the track links. Or enter `Artist - Title`, one song
per line. Paste into **Tracks** and choose **Save playlist**.

If you have a Playlist JSON file from your Spotify account data, choose
**From a Spotify export file** instead.
[Spotify’s export instructions](https://community.spotify.com/forum/en/kb/articles/781-how-can-i-download-playlist-data).

Open **Recordings** to review matches or use **Find matches** to look up
recordings again. Choose **Play** to listen in Oxidify.
[Using local playlists]({{ '/using-oxidify/' | relative_url }}#local-playlists).

## Import Spotify playlists

Even public Spotify playlist links require a Spotify session. Choose **Paste
track list or playlist links** and paste one playlist share link per line,
separately from individual tracks. Oxidify uses the Spotify web import session
if active, or your connected developer app otherwise. What you can import
depends on what Spotify makes available to that session. Development Mode
can read tracks only in playlists you own or collaborate on.

If you already connected a developer app, choose **Import using developer app**
and select **Import** next to a playlist. To pick up changes
later, open the saved copy and choose **More → Refresh from Spotify**.
[Spotify app access rules](https://developer.spotify.com/documentation/web-api/concepts/quota-modes).

## Import with Spotify web sign-in

Choose **Import playlists → Import with Spotify web sign-in** from Home or
Your Library. Choose **Sign in to import Spotify playlists**, sign in in
the separate Spotify window, then choose a playlist or Liked Songs. Leaving
without signing in does not import anything.

This uses Spotify's web-player interfaces, which can change or stop working
without notice. It does not connect Spotify playback. On Windows this feature
uses the Microsoft Edge WebView2 Runtime. Sign out of this import session
from **Settings → About → Back to onboarding**.

## Connect Spotify (optional)
{: #sign-in }

Choose **Connect Spotify** from the account control to use a Spotify
developer app for library and catalogue access. This is separate from
Spotify web sign-in for imports.

Choose **?** next to **Spotify Client ID** on the sign-in screen. It
explains how to set up a free app registration on Spotify's website.
Spotify requires the account that creates it to have Premium. If an app
owner has already granted your account access, enter their app's Client ID.

Choose **Open Spotify dashboard** in the help panel. Create an app and
paste the address from **Copy address** into **Redirect URIs**. Click
**Add**, select **Web API**, and save. Paste the **Client ID** into the
**Spotify Client ID** field on the sign-in screen and choose
**Continue to Spotify**. Keep the Client Secret private.
[See the setup steps]({{ "/make-it-even-faster/" | relative_url }}).

Approve access in your browser, then return to Oxidify. If the browser
stays closed, use **Open sign-in page** or **Copy link** in Oxidify. Enter your Spotify password only on Spotify’s page.
Your sign-in is saved on this computer for the next launch.

An existing shared sign-in can keep working while Spotify accepts it.
If Spotify stops accepting it, follow the setup steps above. Coming
from Fastpotify? Oxidify imports your settings, sign-ins, skins, and
playback credentials from Fastpotify's directories the first time.

## Enable Spotify playback on this computer
{: #enable-playback-on-this-computer }

Playing **Spotify audio** on this computer requires a second browser approval
because Spotify treats streaming as a separate grant
([why]({{ "/how-it-connects/" | relative_url }})). Take it from the device menu (the speaker icon
in the player bar, then **Play here, set up once**) or from Settings.
This option is available when Oxidify can confirm Spotify Premium on the
signed-in account. Oxidify saves the playback approval for later sessions.

After that, this computer shows up as a Spotify Connect device named
**Oxidify** (rename it in Settings), visible from your phone like any
speaker.

## Alternate local audio (optional)

Oxidify offers Spotify Connect playback on this computer when it can
confirm Premium. It selects **Alternate local audio** for a Free account
or when Spotify leaves the plan unconfirmed. You can also select alternate
audio in Settings.
When connected, the app still uses the Spotify Web API for your library and
search. For Spotify tracks, Oxidify searches YouTube and any Piped endpoint
you add in Settings for third-party recordings. yt-dlp and optional Piped
resolve audio streams; yt-dlp can also search if no match qualifies, except
when native YouTube search hits a rate limit. If YouTube prompts for sign-in
or age verification, first check that the video plays in your signed-in
browser. Then add an exported `cookies.txt` under Settings → YouTube cookies;
only yt-dlp gets them.

That mode is not Spotify Connect, not Spotify audio, and not a way to bypass
DRM. Oxidify does not ship a Piped instance. It does embed an official pinned
yt-dlp build in each supported release binary, extracts it into the local state
directory, and never downloads yt-dlp at runtime. A yt-dlp you installed is
preferred over the bundle only when it is strictly newer. Windows installers
from v1.2.1 onward include Node.js. Otherwise, if yt-dlp cannot resolve YouTube
audio, install
[Deno 2.3+](https://docs.deno.com/runtime/getting_started/installation/) or
[Node.js 22+](https://nodejs.org/en/download/) on your PATH and restart Oxidify.
If you use your own yt-dlp, check that it
[includes the challenge scripts](https://github.com/yt-dlp/yt-dlp/wiki/EJS).
Alternate audio plays compatible AAC-LC/M4A, WebM/Opus, MP3, and WAV. You are responsible
for provider endpoints, binaries, and terms. Podcasts are not supported. A weak match is never played; you
can choose to skip to the next track instead. In **Performance** mode playback
can start from audio headers and initial packets; an M4A file with metadata
at the end may need to finish downloading first. **Quality** mode waits for
the entire original recording to download before playback starts. Network
stalls and transient HTTP errors retry and resume from received ranges; several retries in a row without new bytes count as a
failure. A terminal transport or decode failure stops instead of skipping.

## Check the first run in a scratch VM

This is a checklist for a **live** check, not a record that one has been run.
Use a disposable VM and a fresh OS user profile with no Fastpotify data,
saved Oxidify credentials, or personal files. Install a trusted production build,
confirm the VM has audio output and network access, and use only a playlist
and account you are authorized to use. Do not copy credentials, cookies,
sign-in links, or full logs into the handoff.

1. Start Oxidify normally. Under **Import and play here**, choose **Paste
   track list** or **Import a YouTube playlist**. Connecting Spotify is
   optional; **Connect Spotify** is the separate developer-app route.
2. For a track list, enter a known `Artist - Title` on its own line, then
   **Save playlist**. Alternatively use a public or unlisted YouTube playlist
   link. Later these options are under **Your Library → Import playlists**.
3. Open the **Imported** playlist and choose **Play**. Confirm that a track
   starts and can be heard. If a match needs attention, open **Recordings**
   and review it; do not assume a third-party match is Spotify audio.
4. Open the queue, try its row actions, and check the resulting order. Note
   the app version, platform, steps, and whether import and audible playback
   succeeded; report failures without private data. Quit Oxidify, including
   its tray process, then discard the scratch profile or VM.

For a **simulated** check instead, use a binary built with the `demo` feature
and start it with `--demo-local`. It creates a temporary application profile,
loads a sample imported playlist, and simulates local playback. To retain
sample playlist changes between runs, add `--demo-local-profile DIR` with a
scratch directory. For a reproducible Windows offline sample with an empty
playlist fixture, see the [footprint instructions](https://github.com/Master0fFate/oxidify/blob/main/debug/listening-polish/footprint-release-metadata.md#offline-windows-process-sample).
It does not establish that a real provider, import, or sound output works. Do not run plain `--demo` against a real profile: it does
not isolate the normal application directories.

## A few things worth knowing on day one

- **Closing the window does not stop the music.** Oxidify keeps playing
  from the system tray; reopen it from the tray icon and quit from the tray
  menu or Ctrl+Q. On macOS you can also reopen it from the Dock. Settings can
  turn this off.
- **Play requests show their progress.** The player shows activity while
  playback starts.
- **Common actions have shortcuts.** Space plays and pauses (even when a button has focus), Ctrl+F or `/`
  searches, and `Q` opens the queue. Ctrl+/ shows the full list.
- **Rows and cards have context menus.** Right-click a song, playlist, album,
  or artist to see actions such as queue, save, add to playlist, and copy link.

## Build from source

Use [Rust](https://rustup.rs) 1.95 or newer. On Linux, first install the
packages for desktop graphics, audio, and the Spotify sign-in webview.
On Arch:

```sh
sudo pacman -S --needed alsa-lib libpulse libxkbcommon wayland webkit2gtk-4.1 gtk3 dbus
```

On Debian or Ubuntu:

```sh
sudo apt install libasound2-dev libpulse-dev libxkbcommon-dev libwayland-dev \
  libgl1-mesa-dev libwebkit2gtk-4.1-dev libgtk-3-dev libdbus-1-dev
```

Then build and install Oxidify:

```sh
git clone https://github.com/Master0fFate/oxidify
cd oxidify
cargo install --path .
```

A desktop entry ships in `packaging/applications/oxidify.desktop`.

## Fonts for more languages

Oxidify uses system fonts for scripts that its interface font does not
cover, including Chinese, Japanese, Korean, Arabic, Hebrew, Thai, and Indic
scripts. macOS and Windows include fonts for the common cases. On Linux,
install `noto-fonts` and `noto-fonts-cjk` (Arch) or `fonts-noto` and
`fonts-noto-cjk` (Debian or Ubuntu) if titles appear as empty boxes.

![Japanese, Chinese, and Korean titles in a playlist]({{ '/assets/images/scripts.png' | relative_url }}){: width="2131" height="1108" }
