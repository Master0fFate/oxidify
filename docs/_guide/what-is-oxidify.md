---
title: What is Oxidify?
description: Why Oxidify exists, what it supports, and its current limitations.
nav_order: 0
---

{% include discontinued.md %}

## Why Oxidify

The official Spotify client includes a browser engine and can use a
significant amount of memory. Most lightweight alternatives use a terminal
interface. Oxidify provides a small graphical client instead.

Oxidify is a native music player written in Rust with
[egui](https://github.com/emilk/egui). Listen to imported playlists without
connecting Spotify, or connect your account for Spotify features, including
playback through [librespot](https://github.com/librespot-org/librespot).
Oxidify is a single native binary with a layout similar to Spotify's desktop
client.

![Oxidify showing a playlist with the Now Playing view open and a track playing]({{ '/screenshot.png' | relative_url }}){: width="2131" height="1108" }

## What it does

- **Spotify on this computer.** With confirmed Spotify Premium and a separate
  playback approval, Oxidify is a Spotify Connect device: pick it from your
  phone, or press play here. Spotify audio is gapless at up to 320 kbps, with
  optional volume normalisation and an on-disk audio cache.
- **Alternate local audio.** Play imported playlists without connecting a
  Spotify account. Oxidify streams YouTube imports as saved and looks for
  third-party recordings for imported Spotify tracks. Local means playback
  on this computer, not offline playback. This is not Spotify audio; the
  interface labels the source. Follow your account and provider terms.
  [Import a playlist]({{ '/getting-started/' | relative_url }}#listen-without-connecting-spotify).
- **Controls other devices.** Move playback to a speaker, a phone, or
  another computer from the device picker, and keep controlling it: play,
  pause, skip, seek, shuffle, repeat, volume.
- **Library and search.** Browse saved imports or connect a Spotify app for
  library access, catalogue search, and playlist editing. What you can see
  and edit depends on what Spotify makes available to that app.
- **Stays out of the way.** Closing the window keeps the music playing from
  the system tray. MPRIS means your media keys, your bar, and `playerctl`
  see it like any other player. Every common action has a keyboard shortcut.
- **Looks the part.** Pages and the player bar can take a tint from the
  album art of whatever you are looking at or listening to; light and dark
  themes, or follow the system.

## What it does not do

Oxidify deliberately has a limited scope:

- **Connect Spotify with a developer app.** This is optional for local
  imports. To connect, create an app or use one whose owner has granted your
  account access. Spotify requires Premium to create the app registration and
  limits what personal apps can see.
  [Setup guide]({{ "/make-it-even-faster/" | relative_url }}).
- **Spotify Connect on this computer needs confirmed Spotify Premium** and
  a separate browser approval. Free accounts and accounts with an unconfirmed
  plan use alternate local audio for third-party matches. [How it connects]({{ '/how-it-connects/' | relative_url }}).
- Spotify playback on this computer tops out at 320 kbps. Spotify protects its lossless streams
  with DRM that librespot does not support, and Oxidify will not circumvent
  it. See the [upstream discussion](https://github.com/librespot-org/librespot/issues/1583).
- Alternate playback does not support podcasts, and Spotify Lossless is not
  available through it either.
- No video podcasts or social features.
- Oxidify is an **unofficial** client that uses Spotify's public Web API
  and librespot. Optional web sign-in for playlist import uses separate
  Spotify web-player interfaces that can change or stop working without notice.

## Account safety

We discontinued development in part to avoid potential conflicts with
Spotify’s Terms of Service. Changing platform restrictions and the cost of
maintaining integrations also contributed to the decision. Neither Spotify
nor YouTube endorses Oxidify. Review the terms of each service before use.

Sign-in and playback may stop working. If you stop using Oxidify, sign out
of each connection, revoke app access in your account settings and check
for [saved credentials]({{ '/settings-and-files/' | relative_url }}).
Temporary sign-in profiles can remain after a crash or failed cleanup.

## Prior art

Oxidify is derived from
[Fastpotify](https://github.com/crmne/fastpotify) by Carmine Paolino, an MIT
licensed project, and keeps its architecture and much of its code. Fastpotify
itself uses [librespot](https://github.com/librespot-org/librespot) for
Spotify playback. [spotify-tui](https://github.com/Rigellute/spotify-tui),
[spotify-player](https://github.com/aome510/spotify-player), and
[ncspot](https://github.com/hrkfdn/ncspot) demonstrated the scope possible in
a small client.

Oxidify is an independent project, not affiliated with or endorsed by
Spotify AB or by the Fastpotify author. Spotify is a trademark of
Spotify AB.
