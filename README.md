<img src="docs/assets/images/logo.svg" alt="Oxidify logo" width="96">

# Oxidify

> [!IMPORTANT]
> ## Project status: Discontinued
>
> Oxidify is no longer under active development. We built it to explore
> a lightweight native Rust client that combines a Spotify library with
> alternative local audio playback.
>
> We decided to wind down Oxidify to avoid potential conflicts with
> Spotify’s Terms of Service. Changing platform restrictions, the work
> needed to maintain third-party integrations, and the availability of
> established alternatives also informed this decision.
>
> The code and documentation remain public for learning, reference, and
> community forks. Existing releases may stop working as services change.
> No further updates, security fixes, or technical support are planned.
>
> ### Recommended alternatives
>
> - [Spotifast](https://github.com/crmne/spotifast) — Native Spotify client for Premium users.
> - [ytm-rs](https://github.com/grapedjuice/ytm-rs) — Native YouTube Music client with Spotify playlist migration.
>
> Thank you to everyone who used Oxidify, tested it, and shared feedback.

**Your library, native and fast.** A lightweight music player for your
Spotify library, written in Rust with [egui](https://github.com/emilk/egui),
playing music through [librespot](https://github.com/librespot-org/librespot).
It runs on Linux, macOS, and Windows, starts in well under a second, and
draws its interface natively with egui.

**[Download unsupported releases](https://master0ffate.github.io/oxidify/download/)** for
Linux, macOS, or Windows, with installation instructions and checksums.

Oxidify is derived from
[Fastpotify](https://github.com/crmne/fastpotify) and keeps its familiar
layout, library access, and Spotify Connect receiver in one desktop
application, adding resilient alternate local playback for accounts that
cannot use Spotify Connect.

![Oxidify showing a playlist, with the Now Playing view open and a track playing on a remote speaker](docs/screenshot.png)

**Documentation:** the `docs/` directory builds the site: what it is,
getting started, everyday use, and how it connects to Spotify.

## What it does

- **Plays music on this computer.** With confirmed Premium, Oxidify can
  act as a Spotify Connect device. Pick it from your phone, or press play
  here. Gapless, up to 320 kbps, with optional volume normalisation and an
  on-disk audio cache.
  Sample-rate conversion stays continuous across packets when the output
  cannot use Spotify's native 44.1 kHz rate. An
  **alternate local audio** mode keeps Spotify metadata and plays a
  third-party match instead; that is not Spotify audio and not Spotify
  Connect.
- **Alternate local audio.** Spotify Free listeners can import playlists
  without connecting a Spotify developer app and play recordings from
  alternate sources. Premium users can select this mode too.
  [Get started with Spotify Free](#use-oxidify-with-spotify-free).
- **Controls every other device.** Move playback to a speaker, a phone, or
  another computer from the device picker, and keep controlling it: play,
  pause, skip, seek, shuffle, repeat, volume. Devices that refuse remote volume
  changes show disabled volume controls instead of failing requests.
- **Finds speakers on your network.** A librespot, spotifyd, or hardware
  receiver waiting on the LAN is invisible to Spotify's API until it has an
  account. Oxidify discovers those over mDNS and connects them for you,
  after which they behave like any other Spotify Connect device.
- **The layout you know.** One bar across the top holds navigation, Home,
  search, and your account; Your Library, the page, and an optional side
  panel sit beneath it as separate rounded panels, with the player bar
  along the bottom. At high zoom in narrow windows, navigation scrolls
  horizontally and player controls compact rather than overlap.
- **Opens at once.** The playlist list, Liked Songs, and every playlist
  you have opened before are kept on disk and show the moment the app
  starts; Spotify's answer replaces them only where something changed.
  A playlist's pages are fetched several at a time and show in order,
  so a long one fills in seconds instead of a page per scroll.
- **Library access.** Playlists, Liked Songs, saved albums, followed
  artists, podcasts, and saved episodes, filterable in Your Library and as
  full pages. Library rows pin to the top and drag into your own order, and
  the panel folds down to a rail of covers when the page needs the room.
  The sort control switches between recently played and your own order and
  between full rows, compact rows, and a grid of covers; Appearance does the
  same for track tables.
- **Now Playing view.** A panel beside the page with the playing cover
  large, the artist, and what is next in the queue, from the button in the
  player bar or the arrow on the playing cover. Now Playing and Queue menus
  offer links to Spotify items or to known YouTube recordings in local playlists.
- **Search** across songs, artists, albums, playlists, podcasts, and episodes,
  with a top result and per-type views. A search goes out as two requests
  at once, the catalogue and the playlists, and each shows the moment it
  lands; typing on cancels the ones still travelling.
- **Home** with shortcuts to what you played last, Made for you, Recently
  played, your top artists and songs, and recommendations, with chips to
  show all of it, music only, or your podcasts and saved episodes. The full
  Top songs page restores its first 50 songs from an account-scoped cache
  (up to six hours old), then refreshes from Spotify.
- **Artist pages** with popular songs, a filterable discography, and related
  artists. **Album**, **playlist**, and **podcast** pages support playback
  from any row. Started podcast episodes continue from their saved position;
  finished episodes start over. Playing an episode inside a playlist keeps
  that playlist and its displayed order.
- **Refresh the current page** with the circular arrow beside Settings in
  the top bar. It requests fresh Spotify data, bypassing the page's
  metadata cache while still respecting Spotify rate limits.
- **Responsive track tables.** Sorted and filtered views are cached between
  frames and refreshed when their inputs change. Sorted Liked Songs also
  plays in its displayed order from the page's play button.
- **Playlists you own** can be created, renamed, described, reordered, and
  edited: add from any row's menu (type to find the destination) or by dragging
  a song, including the one that is playing, onto a playlist in the sidebar or
  between rows of an open playlist. Adding a song that is already there asks
  first. The destination filter stays open while you type or scroll. Remove
  from the playlist page even while sorted or filtered; positional moves are
  available only in the playlist's original order.
- **Queue** as a side panel or a page, with covers and centered song titles
  without artist names. In alternate playback, click an upcoming song to
  play it here, even without signing in to Spotify. Add songs from a row menu.
- **Lyrics** beside whatever is playing, timed lines that follow the song,
  from Spotify or [LRCLIB](https://lrclib.net). `F` or `F11` fills the window
  with them, the cover large beside the words, and `Q` adds the queue as a
  column. Alternate playback starts audio before loading new lyrics.
- **Click a cover** at the top of a playlist, album, artist or podcast page to
  see it enlarged.
- **Less motion.** On Windows and macOS, Oxidify follows the system setting
  for animations and skips its fades and easing when it asks for none.
- **Album-art colour.** Pages and the player bar can take a tint from the
  cover of what you are looking at or listening to, and the bar fades from
  one song's colour to the next. Turn it off in Settings and the interface
  stays in its neutral chrome. The accent is Oxidify's oxide, the blue to
  purple to orange of its logo; Settings → Appearance offers a green instead.
- **Light and dark**, or follow the system.
- **Winamp mini player.** `Ctrl+M`, or the button at the right end of the
  player bar, turns the window into a tiny player that
  wears classic `.wsz` skins, drawn pixel for pixel at 1x to 4x, with the
  spectrum analyser, the playlist, and the equalizer hanging under it as
  they did; the logo in the skin brings the big window back. Drop a skin
  from the [Winamp Skin Museum](https://skins.webamp.org) on either window
  to add it.
- **Equalizer.** Winamp's ten bands and presets for local Spotify playback,
  in Settings and in the skin. AUTO on the skin lays the bands flat. The bands
  compensate for their overlap so their combined response meets the sliders;
  the graph uses the same digital filters as playback. Alternate audio
  goes through the same equalizer.
- **Liked Songs in two presses.** The plus beside a song adds it to Liked
  Songs. Once it is there, the check opens the Add to playlist sheet:
  Liked Songs and the playlists you can edit, the ones already holding the
  song under Saved in with a check, the rest with an empty circle. Tick or
  untick any of them, Liked Songs included, and Done applies it all at
  once; Enter in the search adds to the first match straight away.
- **Your listening.** A page of what you actually played: time listened, plays,
  the songs, artists and albums you played most, a chart by day or month,
  and your streak, over the last 7 days, 30 days, 12 months or all time. A play is counted on
  this computer once a song has played for half a minute (half of a shorter
  song), kept in a file you
  can clear, and nothing about it leaves the machine.
- **Jump anywhere.** `Ctrl+K` opens a palette over the page that finds any
  song, playlist, album, artist or podcast already in your library as you
  type, offline and at once, plus a handful of commands. Enter plays a song
  or opens anything else; `Ctrl+Enter` plays a playlist, album or artist.
- **Keyboard-first.** Every common action has a shortcut (`Ctrl+/` or `?` lists
  them).
- **Keeps playing when you close the window.** The window closes for real,
  the music and the process stay in the system tray (Linux status notifier),
  and clicking the tray, or your desktop's media controls, brings a window
  back. No compositor-specific tricks, so it behaves the same on any
  desktop. Quit from the tray menu or `Ctrl+Q` (or `oxidify quit` on Windows
  and macOS); turn the behaviour off in Settings if you prefer close-to-quit.
  On macOS the Dock icon stays present,
  and clicking it opens the window again.
- **Updates.** Click **Update available** to download and verify the right
  package in the background. **Update ready** means it will install when you
  quit Oxidify. Closing the window to the tray keeps the app running.
  If Oxidify cannot update your install in place, the button opens the
  official release page. Checks run once a day or from Settings → About →
  Check for updates. You can turn automatic checks off.
- **Visible network activity.** Pages show spinners while they load. An
  indicator appears in the top bar when a Spotify request takes more than a
  moment or is waiting for a rate limit.
- **One instance.** Launching it again brings the existing window forward
  instead of starting a second copy, on every platform.
- **Desktop integration.** MPRIS on Linux, so media keys, the shell, and
  `playerctl` see Oxidify like any other player. On macOS and Windows,
  `oxidify next` and its siblings drive the running app from a terminal,
  a launcher, or a hotkey.
- **Discord status.** Settings → Show on Discord puts the song playing on
  this computer on your Discord profile as Listening to Oxidify, with its
  artwork, artists, and timing when known. Alternate audio still links to the
  YouTube Music recording. Oxidify crops YouTube thumbnails to squares in
  the app. Discord uses the original public YouTube thumbnail when no
  Spotify cover is available, or the Oxidify logo if Discord rejects it.
  Status sharing is off until you turn it on.

## Install

Prebuilt binaries and installers for macOS, Windows, and Linux live on the
[releases page](https://github.com/Master0fFate/oxidify/releases). Or build
the single binary yourself with a stable Rust toolchain (1.95 or newer):

```bash
cargo install --path .
```

On Linux you also need the development packages for ALSA, PulseAudio (which
covers PipeWire), WebKitGTK 4.1, GTK 3, D-Bus, and the usual windowing libraries, for example on Arch:

```bash
sudo pacman -S --needed alsa-lib libpulse libxkbcommon wayland webkit2gtk-4.1 gtk3 dbus
```

and on Debian or Ubuntu:

```bash
sudo apt install libasound2-dev libpulse-dev libxkbcommon-dev libwayland-dev \
  libgl1-mesa-dev libwebkit2gtk-4.1-dev libgtk-3-dev libdbus-1-dev
```

With [Nix](https://nixos.org), `nix develop` provides all of it, along with
the exact toolchain `rust-toolchain.toml` pins.

Titles in a script the interface font does not cover -- Chinese, Japanese,
Korean, Arabic, Hebrew, Thai, the Indic scripts and a dozen more -- are drawn
with a face borrowed from the system rather than bundled, which would cost
more than ten megabytes for Chinese alone. macOS and Windows carry faces for
the common ones; on Linux install the Noto families for the scripts you
listen to, for example `noto-fonts` and `noto-fonts-cjk` (Arch) or
`fonts-noto` and `fonts-noto-cjk` (Debian or Ubuntu). A script with no face
installed still shows as empty boxes.

To package an existing Windows build, see
[repackaging a Windows installer locally](https://github.com/Master0fFate/oxidify/blob/main/CONTRIBUTING.md#repackage-a-windows-installer-locally).

A desktop entry is provided in `packaging/applications/oxidify.desktop`.

Coming from Fastpotify? The first run imports your settings, sign-ins,
skins, and playback credentials from Fastpotify's directories, once, and
never writes back to them.

## Use Oxidify with Spotify Free

Choose **Import and play here** to start with a local playlist; connecting
Spotify is optional. You can also import later through **Your Library →
Import playlists** (expand the sidebar if it is collapsed). Web import has a
separate Spotify sign-in, and returning without signing in does not import
anything. To reopen setup, choose **Settings → About → Back to onboarding**.
For a short live first-run checklist and a separate simulated sample, see
[Getting Started](docs/_guide/getting-started.md#check-the-first-run-in-a-scratch-vm).

You don’t need Spotify Premium or a developer app to import and play local
playlists in Oxidify:

- **Spotify web sign-in:** Choose **Your Library → Import playlists → Import with Spotify web sign-in**, then **Sign in to import Spotify playlists**. Sign in in the separate Spotify window, then choose a playlist or Liked Songs. This uses Spotify's web player interface, which can change without notice and may stop working. It is separate from the developer-app connection. Tracks with valid metadata are imported even when Spotify marks them unplayable; alternate local audio looks for third-party recordings.
- **Paste track list or playlist links:** Copy individual songs from Spotify
  desktop, or enter `Artist - Title` one song per line. The paste screen
  flags invalid lines before saving. To copy whole Spotify playlists, paste
  one Spotify playlist share link per line instead. Don’t mix playlist
  links with songs. Even public Spotify playlists require a Spotify session;
  use **Import with Spotify web sign-in** or an existing developer-app connection.
  Spotify Development Mode can read tracks only in playlists you own or
  collaborate on. When Spotify shares a playlist, its name and cover come with it.
- **Import a YouTube playlist:** Paste public or unlisted YouTube or YouTube
  Music playlist links, one per line. No YouTube sign-in is needed. Oxidify
  keeps the original recordings and order, skips unavailable entries, and
  uses the playlist’s own artwork when YouTube exposes it, or the first
  available recording’s thumbnail otherwise. These entries are saved YouTube
  recordings, not Spotify matches, and no replacement search runs on import.
- **From a Spotify export file:** Request your [Spotify account
  data](https://www.spotify.com/account/privacy/). When it arrives,
  choose **Choose Spotify export file** on the opening screen, or
  **Your Library → Import playlists → From a Spotify export file**, and pick a
  Playlist JSON file from the download. Oxidify imports its playlists
  with their names and track order.

Your playlists appear under **Your Library**, marked **Imported**. Choose
**Play** to listen through alternate local audio (not Spotify streaming),
and open **Recordings** to check a match or save eligible suggestions
as a group. **View recording** shows the saved video’s YouTube Music URL:
click it to open it, or use **Copy link**, even if playback fails.
For a missing song, choose **Add recording** and check a pasted
YouTube Music or YouTube video link before saving it. Oxidify ignores title
labels such as **HD** and **Remastered** but keeps live takes and remixes
separate. The video title can supply the artist credits for a label upload,
but a Topic or VEVO channel naming a different artist requires review.
The playlist stays on this device and opens without signing in.

The separate developer-app library import needs Spotify Web API access. Spotify requires the
owner of a Development Mode app to have active Premium. If you have an
authorized connection, choose **Import playlists → Import using developer app**
in **Your Library** to copy playlists and their covers when available. If you
are signed out, choose **Connect developer app to import** there first. You can set
your own cover with the pencil on any imported playlist.
[Using local playlists](docs/_guide/using-oxidify.md#local-playlists).

If web import fails while reading playlists, use the [live import diagnostics](debug/)
without sharing the full app log. If Windows blocks sign-in with `WSP-location`
and `untrusted-directory-write-access` at ancestor depth 2, use the
[read-only profile location check](debug/#windows-sign-in-profile-location).

## Sign in

Choose **Connect Spotify** from the account control in the top bar, then
**?** for help connecting a Spotify developer app. The owner of that
developer app needs Premium. If Spotify rejects your old sign-in, you can
still [use Oxidify without connecting your account](#use-oxidify-with-spotify-free).

1. Choose **Open Spotify dashboard**, then **Create app**. Give the app
   a name and a short description.
2. Use **Copy address** in Oxidify and paste it into Spotify's
   **Redirect URIs** field. The address is `http://127.0.0.1:8989/login`.
   Click **Add**, select **Web API**, and save.
3. Paste Spotify's **Client ID** into the **Spotify Client ID** field on
   the sign-in screen and choose **Sign in with Spotify**. Keep the Client
   Secret private.
4. Approve access in your browser and return to Oxidify. If the browser
   stays closed, use **Open sign-in page** or **Copy link** in Oxidify.

Oxidify keeps your sign-in on this computer so it can reopen your library
after a restart. A working shared sign-in from an older version can keep
working while Spotify accepts it. To switch apps, open **Settings** →
**Account** and choose **Sign out**, then enter the new Client ID on the
sign-in screen. [Spotify app setup and troubleshooting](docs/_guide/make-it-even-faster.md).

Playing here through Spotify Connect takes a separate browser approval
and requires a confirmed Premium account. Open the device menu and choose
**Play here, set up once**, or use Settings. Oxidify saves that approval
for later sessions.

## Alternate local audio

For a Free account, or until Spotify confirms Premium, Oxidify selects
**Alternate local audio** instead of attempting Spotify playback. Premium
users can also select it under Settings → Playback on this computer. With a
connected Spotify account, the mode still uses the Web API for library,
search, and metadata. With a local playlist it can run without a Spotify
sign-in. It searches YouTube and, if you configured one, a Piped-compatible
endpoint in parallel. All results use the same title, artist, duration, and
mismatch score; the higher-scoring source wins. A match at 90% or above ends
the race early and cancels slower providers.

Native asynchronous Rust HTTP is used for YouTube **search**. The **Alternate
playback mode** in Settings offers:

- **Performance** (default): prefer compatible direct audio at 40–96 kbps
  from yt-dlp, racing Piped for URLs if configured. Start decoding from the
  first playable part while the rest streams. If a format cannot start
  progressively, try another format of the same recording instead of
  waiting for the full file.
- **Quality**: use yt-dlp's `bestaudio` selection when supported, otherwise
  use its highest-ranked compatible direct audio. Always wait for the full
  download before playback.

Neither mode remuxes or transcodes audio. Native playback supports YouTube's
mono or stereo AAC-LC/M4A and WebM/Opus, as well as direct MP3 and WAV.
Manifest-only streams are not playable in Oxidify. rusty_ytdl is search-only.
Search results are remembered for
seven days (a search with no confident match for 15 minutes, and a match is
forgotten when its video fails to play) and resolved media URLs until shortly
before they expire, in a bounded file in the state directory. Matching a
local playlist can also look up one automatically selected recording's URL
in the background, without fetching audio; playback shares the result or
any lookup still in progress. HTTP range fetch starts from headers and
seeks into undownloaded regions; background read-ahead then
fills the rest of the selected recording. When you skip, up to two recent
recordings can finish downloading in memory while the newly selected track
starts. Completed recordings can replay from memory during this playback
session; they are not saved to the disk audio cache. Release builds
embed one official pinned `yt-dlp` executable, extract it into the local state
directory, and never download it at runtime. A user-installed `yt-dlp` replaces
that bundle only when its version is strictly newer than the pin. The
**yt-dlp path** setting is available with either audio source because YouTube
playlist import uses it too. Spotify tokens are never sent to those tools, and
the result is not Spotify audio.
Some YouTube audio URLs need a JavaScript runtime, especially when signed in.
Windows installers from v1.2.1 onward include a private copy of Node.js for
yt-dlp. Setup installs it offline alongside Oxidify without changing PATH.
For older installers, the portable ZIP, source builds, macOS, and Linux, install
[Deno 2.3+](https://docs.deno.com/runtime/getting_started/installation/)
or [Node.js 22+](https://nodejs.org/en/download/) on your PATH, then restart
Oxidify. The bundled yt-dlp includes the challenge scripts; if you use your
own yt-dlp, make sure it [includes them too](https://github.com/yt-dlp/yt-dlp/wiki/EJS).
If YouTube prompts for sign-in or age verification, confirm the video plays
in your signed-in browser first. Settings → YouTube cookies accepts a
`cookies.txt` (Netscape format) exported from that browser: paste its path
or drop the file on the Settings page. Only its
youtube.com cookies are kept, owner-only, in the credentials directory. Each
yt-dlp search or stream lookup gets its own copy in an owner-only scratch
folder, deleted when the run ends; any copy left behind is cleared the next
time alternate playback starts. Spotify, native search, Piped and YouTube
playlist import never get them.
YouTube rotates the cookies of an open browser session, so an export from a
private window that you then close tends to keep working longer. You are responsible
for the endpoint and any binary you run, and for their terms of use. Nothing
here is approved or authorized by Spotify or by YouTube, and Oxidify makes no
claim that it is.
If a linked or imported YouTube recording fails to play, Oxidify keeps that
choice. Check the same video in your browser. A generic yt-dlp lookup failure
does not tell you whether the saved cookies were accepted.
Podcasts are not supported in that mode. Weak matches are never played.
Performance starts when the headers and first packets are in, not after a
fixed time buffer. The player bar follows the matched recording's own length, which
is rarely exactly Spotify's, so the position and seeking follow what is
actually playing.
An M4A file with its `moov` atom at the end can start early when a compact
metadata range arrives ahead of the media. If the metadata cannot be
fetched separately and no progressive format is available, use Quality to
wait for the full download.
Seeking in WebM/Opus reopens the stream and decodes forward to the target;
seeks past the downloaded audio may take longer.
Network stalls and transient HTTP errors retry with bounded backoff and
resume from the ranges already received; expired media URLs are refreshed.
A connection that brings no new bytes through several retries in a row
counts as failed. A terminal transport or decode failure stops the current
track instead of skipping it.

## Limitations of the final release

The v1.2.6 Linux x86_64 download requires glibc 2.43 or newer. On older
systems, [build from source](docs/_guide/getting-started.md#build-from-source)
using your distribution’s libraries.

If an imported song sounds too fast, check **View recording** for a speed
edit. Automatic matching penalizes unrequested sped-up versions, but a
saved selection stays in place until you change it. During a search,
**Retrying YouTube searches** means Oxidify is retrying failed lookups.
Playback, matching, sign-in, and artwork depend on external services.
The in-app updater checks GitHub releases and cannot guarantee ongoing
compatibility or security fixes.

## Account safety

Oxidify is an unofficial client. Spotify playback through librespot requires
Premium, but Oxidify can't guarantee account safety. Oxidify doesn't offer
Spotify ad blocking, track export, or artificial streaming.

Alternate playback uses third-party audio, not Spotify streams. The terms of
your account and of the services you use still apply.

## Keyboard shortcuts

| Shortcut | What it does |
| --- | --- |
| `Space` | Play or pause |
| `Ctrl+←` / `Ctrl+→` | Previous or next |
| `Shift+←` / `Shift+→` | Seek 10 seconds |
| `Ctrl+↑` / `Ctrl+↓` | Volume |
| `M` | Mute |
| `B` | Like or unlike the playing song |
| `S` / `R` | Shuffle / cycle repeat |
| `Q` | Queue panel |
| `Ctrl+F` or `/` | Search |
| `Ctrl+B` | Show or hide Your Library |
| `Alt+←` / `Alt+→`, or mouse side buttons | Back or forward |
| `Ctrl+H` (`Cmd+Shift+H` on macOS) / `Ctrl+L` | Home / Liked Songs |
| `Ctrl+Shift+A` / `Ctrl+Shift+B` | Playing artist / album |
| `Ctrl+M` (`Cmd+Shift+M` on macOS) | Winamp mini player |
| `F` or `F11` | Full-screen lyrics |
| `Ctrl+,` | Settings |
| `Ctrl+/` or `?` | All shortcuts |
| `Ctrl+Q` | Quit |

Otherwise, on macOS, `Cmd` replaces `Ctrl`.

## Controlling it from outside

On Linux, Oxidify is an MPRIS player, so `playerctl --player=oxidify
play-pause` already works.

macOS and Windows have no such bus, so the same verbs are subcommands. They
talk to the instance already running and print nothing on success:

```
oxidify play-pause          oxidify volume 40
oxidify play                oxidify volume-up [percent]
oxidify pause               oxidify volume-down [percent]
oxidify next                oxidify mute
oxidify previous            oxidify shuffle [on|off]
oxidify seek 15             oxidify repeat [off|context|track]
oxidify seek -- -15         oxidify like
oxidify seek-to 90          oxidify play-uri spotify:playlist:37i9…
oxidify show                oxidify transfer <device-id>
oxidify now-playing [--raw] oxidify devices [--raw]
```

`shuffle` and `repeat` toggle when asked for nothing in particular and set
the state outright when given one, which is what a button that draws the
current state wants: a missed update otherwise leaves the two disagreeing
until the next press. `like` saves the playing track to your library, or
takes it back out.

`now-playing` prints one readable line; `--raw` prints the fields
tab-separated (state, title, artists, album, position_ms, duration_ms,
volume, shuffle, repeat, art_url, saved, device) for a script that wants
one of them. `saved` is `yes`, `no`, or `unknown` while the answer is still
on its way. The last three fields were added after the first nine, and
appended rather than woven in, so a script written against the older shape
still reads correctly.

`devices` lists the Spotify Connect devices, id first, the active one
marked with `*`; `--raw` prints them as JSON. The app only refreshes that
list while its own picker is open, so asking for it also asks it to look
again: on a cold list the first call can come back empty and the next one
has it.

A verb exits non-zero when Oxidify is not running.

On Windows the release build is a windowed program, so `cmd` and
PowerShell print its answer without waiting for it: the prompt can come
back first, and the exit code is not reported. A script that needs to wait
can pipe the output, as in `oxidify now-playing | more`.

The channel is one per computer, not one per user. When several people
are signed in at once (fast user switching or Remote Desktop), the first
to start Oxidify holds it; the others' Oxidify still starts, without
control over the first one's player. On Windows, control verbs carry a random
256-bit secret held in the current user's session Credential Manager. On
macOS, control uses a Unix-domain socket whose peer identity must match the
player's OS user. If authentication is unavailable, control is refused.
`now-playing` and `devices` still answer any local caller over TCP; these
snapshots are not private.

Launchers such as Raycast or Alfred can use these commands to control
playback. Integrations should invoke the CLI commands above. Older clients
that send a home-directory hash over TCP cannot authenticate and must be
updated.

## Settings

Settings live in one readable JSON file (`~/.config/oxidify/settings.json`
on Linux). They include the Connect device name, bitrate, normalisation,
autoplay, gapless playback, the audio backend (PulseAudio/PipeWire or ALSA
on Linux), audio cache size, theme, accent, whether Your Library is shown,
folded to a rail, or a grid, whether pages take colour from artwork, the mini player's skin and size, and the alternate
playback fields (`playback_backend`, `piped_api_base`, `ytdlp_path`,
`alternate_min_score`, `alternate_skip_on_miss`) and the proxy choice
(`proxy_mode`, `proxy_host`, `proxy_port`, `proxy_username`). A proxy
carries everything Oxidify asks of the network: `system` follows the
environment and platform settings, `off` connects directly no matter
what, `http` and `socks5` use one named proxy. Spotify playback itself
can only tunnel through `http`; with `socks5` it connects directly while
the Web API, artwork, lyrics and alternate playback use the proxy. Its optional password
never sits in the settings file; it is kept alone, with owner-only
permissions, in the credentials directory, as are optional YouTube cookies. A changed proxy applies the
next time Oxidify starts.
Playback settings apply when you press **Apply and restart playback**.
Switching source stops the other engine so both never run at once. The
default remains Spotify Connect.

Caches (audio, artwork) live under the cache directory and can be deleted at
any time without signing you out. On Windows, Oxidify also removes old update
staging and yt-dlp unpacking leftovers at startup. See
[Settings & Files](docs/_reference/settings-and-files.md).

## How it is built

- `src/alternate/`: opt-in third-party match playback (native YouTube, optional
  Piped, and yt-dlp fallback), ranking, bounded lookup caches, and a local
  engine that is not Spirc. Audio downloads into a bounded buffer and starts
  before the file finishes. Official yt-dlp is pinned per target.
- `src/player.rs`: the librespot session, player, mixer, and Spirc (Spotify
  Connect) wrapped into one engine that folds player events into a state
  snapshot for the interface.
- `src/api/`: one routing gateway over independent shared and personal Web API
  sessions, each with bounded concurrency and coordinated `Retry-After`
  handling. Capability profiles select current endpoint contracts before a
  request is dispatched.
- `src/backend.rs`: a tokio runtime on its own thread; the interface talks to
  it through channels and is woken with `request_repaint`, so the app is idle
  when nothing happens.
- `src/images.rs`: album art as an egui bytes loader with a disk cache and
  time-based eviction, plus the accent-colour extraction.
- `src/app.rs`, `src/model.rs`, `src/ui/`: state, navigation, and the views.
  Views collect `Action`s while drawing and the app applies them afterwards.
- `src/mpris.rs`: Linux media controls on a dedicated thread.

Oxidify pins its Rust toolchain in `rust-toolchain.toml`. CI and local
development use `cargo gc` to keep recent build artifacts and reclaim older ones.
`cargo gc test --all-features`
covers the API models, dual-session routing, PKCE, the player state machine,
and a headless render of every page, panel, and dialog.

To inspect a deterministic local sample without connecting Spotify, use a
binary built with the `demo` feature and run it with `--demo-local`. It uses
a temporary application profile and simulated playback; it does not prove a
real import or audio stream works. Optionally add `--demo-local-profile DIR`
to keep sample playlist changes in a scratch directory. Plain `--demo` does
not isolate the normal application directories: use it only in an isolated
profile or VM, never on a real profile. The
[first-run checklist](docs/_guide/getting-started.md#check-the-first-run-in-a-scratch-vm)
separates live and simulated checks.

## Contributing

Development has ended. Forks can use [CONTRIBUTING.md](CONTRIBUTING.md)
for the original design principles, product boundaries, and local checks.

## Provenance and legal

Oxidify is an independent, MIT-licensed project derived from
[Fastpotify](https://github.com/crmne/fastpotify) by Carmine Paolino; see
[NOTICE](NOTICE) for the required attribution. The original MIT license and
copyright are preserved in [LICENSE](LICENSE).

Oxidify is not affiliated with, endorsed by, or sponsored by Spotify AB or
by the Fastpotify author. Spotify is a trademark of Spotify AB. Oxidify is
an unofficial client built on Spotify's public Web API and librespot;
nothing in it implies Spotify's approval, and Spotify changes these
interfaces from time to time.

Oxidify stands on [librespot](https://github.com/librespot-org/librespot),
[egui](https://github.com/emilk/egui), the [Inter](https://rsms.me/inter/)
typeface (OFL), and [Lucide](https://lucide.dev) icons (ISC). Release builds
may embed [yt-dlp](https://github.com/yt-dlp/yt-dlp) (Unlicense); see
[third_party/yt-dlp/NOTICE](third_party/yt-dlp/NOTICE). The Windows installer
ships an official [Node.js](https://nodejs.org/) binary and its consolidated
license and third-party notices in `runtime/node-LICENSE.txt`.
