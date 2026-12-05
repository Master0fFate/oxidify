---
title: Getting Started
description: Install Oxidify, import a playlist or sign in, and get started with playback.
nav_order: 2
---

## Install

The [Download page](/download/) has installers and archives for macOS,
Windows, and Linux.

Or build from source with [Rust](https://rustup.rs) 1.95 or newer:

```sh
git clone https://github.com/Master0fFate/oxidify
cd oxidify
cargo install --path .
```

On Linux the GUI needs the development packages any egui application does,
plus audio. On Arch:

```sh
sudo pacman -S --needed alsa-lib libpulse libxkbcommon wayland
```

On Debian or Ubuntu:

```sh
sudo apt install libasound2-dev libpulse-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev
```

Oxidify uses system fonts for scripts that its interface font does not
cover, including Chinese, Japanese, Korean, Arabic, Hebrew, Thai, and Indic
scripts. macOS and Windows include fonts for the common cases. On Linux,
install `noto-fonts` and `noto-fonts-cjk` (Arch) or `fonts-noto` and
`fonts-noto-cjk` (Debian or Ubuntu) if titles appear as empty boxes.

![Japanese, Chinese, and Korean titles in a playlist](/assets/images/scripts.png)

A desktop entry ships in `packaging/applications/oxidify.desktop`.

## Import Spotify playlists

You can start without connecting Spotify. See
[Use Oxidify with Spotify Free](https://github.com/Master0fFate/oxidify#use-oxidify-with-spotify-free).

If you're already connected through an authorized developer app, choose
**Import playlists → Import using developer app** in **Your Library**. Choose **Import** next to a
playlist. To pick up changes later, open the saved copy and choose
**More → Refresh from Spotify**.
[Spotify app access rules](https://developer.spotify.com/documentation/web-api/concepts/quota-modes).

## Import with Spotify web sign-in

Choose **Import playlists → Import with Spotify web sign-in** from Home or
Your Library. Choose **Sign in to import Spotify playlists**, sign in in
the separate Spotify window, then choose a playlist or Liked Songs. On your
first launch, if you open this setup from Home, the 1.1.0 prerelease offers
**Continue without Spotify** to return to Home without signing in or
importing anything.

This uses Spotify's web-player interfaces, which can change or stop working
without notice. It does not connect Spotify playback. Sign out of this import
session from **Settings → About → Back to onboarding**.

## Paste tracks without signing in

Choose **Paste track list** on the opening screen, or reopen it through
**Settings → About → Back to onboarding**. To copy a whole list at once,
open the playlist in the Spotify desktop app, click a song, and press
Ctrl+A then Ctrl+C (Cmd+A then Cmd+C on Mac) to copy the track links.
With a Spotify account data download, choose **Choose Spotify export file**
there and pick a Playlist JSON file. [Spotify's copy instructions](https://community.spotify.com/forum/en/kb/articles/781-how-can-i-download-playlist-data).

Name the playlist, paste the links into **Tracks**, and choose **Save
playlist**. You can also enter `Artist - Title`, one song per line. Choose
**Find matches** to look up recordings, then open **Recordings** to
review the results. Choose **Play** to listen in Oxidify. [Using local playlists]({{ "/using-oxidify/" | relative_url }}#local-playlists).

## Sign in

Choose **?** next to **Spotify Client ID** on the sign-in screen. It
explains how to set up a free app registration on Spotify's website.
Spotify requires the account that creates it to have Premium. If an app
owner has already granted your account access, enter their app's Client ID.

Choose **Open Spotify dashboard** in the help panel. Create an app and
paste the address from **Copy address** into **Redirect URIs**. Click
**Add**, select **Web API**, and save. Paste the **Client ID** into the
**Spotify Client ID** field on the sign-in screen and choose
**Sign in with Spotify**. Keep the Client Secret private.
[See the setup steps]({{ "/make-it-even-faster/" | relative_url }}).

Approve access in your browser, then return to Oxidify. If the browser
stays closed, use **Open sign-in page** or **Copy link** in Oxidify. Enter your Spotify password only on Spotify’s page.
Your sign-in is saved on this computer for the next launch.

An existing shared sign-in can keep working while Spotify accepts it.
If Spotify stops accepting it, follow the setup steps above. Coming
from Fastpotify? Oxidify imports your settings, sign-ins, skins, and
playback credentials from Fastpotify's directories the first time.

## Enable playback on this computer

Playing music *on this machine* requires a second browser approval because
Spotify treats streaming as a separate grant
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
The app still uses the Spotify Web API for your library and search, then looks
up a third-party match. Native YouTube is ready without extra setup. You can
also add a Piped endpoint in Settings. Those providers search concurrently and
the existing match score chooses the strongest result. Search and stream
lookups are remembered in a bounded file. yt-dlp resolves the playable audio
URL, racing Piped when you set one, and also searches when the others find no
match. If YouTube makes yt-dlp confirm it is not a bot, add a
`cookies.txt` from a browser signed in to YouTube under Settings → YouTube
cookies; only yt-dlp gets them.

That mode is not Spotify Connect, not Spotify audio, and not a way to bypass
DRM. Oxidify does not ship a Piped instance. It does embed an official pinned
yt-dlp build in each supported release binary, extracts it into the local state
directory, and never downloads yt-dlp at runtime. A yt-dlp you installed is
used only when its version is strictly newer than that pin. Install
[Deno 2.3 or later](https://docs.deno.com/runtime/getting_started/installation/)
on your PATH for full YouTube format support through yt-dlp. You are responsible
for provider endpoints, binaries, and terms. Podcasts are not supported. A weak match is never played; you
can choose to skip to the next track instead. Playback starts as soon as the
audio headers are in. An M4A file with metadata at the end may wait until download
finishes. Network stalls and transient HTTP errors retry and resume from
received ranges; several retries in a row without new bytes count as a
failure. A terminal transport or decode failure stops instead of skipping.

## A few things worth knowing on day one

- **Closing the window does not stop the music.** Oxidify keeps playing
  from the system tray; reopen it from the tray icon and quit from the tray
  menu or Ctrl+Q. On macOS you can also reopen it from the Dock. Settings can
  turn this off.
- **Play requests show their progress.** A pressed play button spins until
  Spotify responds.
- **Common actions have shortcuts.** Space plays and pauses (even when a button has focus), Ctrl+F or `/`
  searches, and `Q` opens the queue. Ctrl+/ shows the full list.
- **Rows and cards have context menus.** Right-click a song, playlist, album,
  or artist to see actions such as queue, save, add to playlist, and copy link.
