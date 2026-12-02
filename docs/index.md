---
layout: home
title: Oxidify
description: A fast, native music player for your Spotify library, for Linux, macOS, and Windows, written in Rust.
permalink: /
hero:
  name: Oxidify
  text: Your library, native and fast
  tagline: A lightweight player for your Spotify library with local playback, alternate audio for accounts without Premium, and Spotify Connect controls for Linux, macOS, and Windows.
  actions:
    - theme: brand
      text: Download
      link: /download/
    - theme: alt
      text: What is Oxidify?
      link: /what-is-oxidify/
    - theme: alt
      text: GitHub
      link: https://github.com/Master0fFate/oxidify
  image:
    src: /screenshot.png
    alt: "Oxidify showing the Late night focus playlist with the Now Playing view open, a track playing, and Your Library on the left"
    width: 1860
    height: 1200

features:
  - icon: ⚡
    title: Lightweight
    details: A native binary with no embedded browser engine. It starts in well under a second and uses little memory while it runs.
  - icon: 🔊
    title: Spotify Connect
    details: Play locally, gapless and at up to 320 kbps, or control playback on a speaker, phone, or TV from the same window.
  - icon: 🎧
    title: Plays without Premium
    details: "Free and unconfirmed accounts use alternate local playback: third-party matches played locally, labelled by their real source, under your responsibility."
  - icon: 📚
    title: Library and search
    details: Browse playlists, Liked Songs, albums, artists, and podcasts. Search the catalogue and edit playlists you own.
  - icon: 🎨
    title: Familiar interface
    details: Pages and the player can take their colour from the album art. Choose a light or dark theme, or follow the system.
  - icon: ⌨️
    title: Desktop controls
    details: Keyboard shortcuts, MPRIS media controls on Linux, and a tray option that keeps music playing after you close the window.
  - icon: 🔓
    title: Open source
    details: MIT-licensed Rust built with egui and librespot. The connection and credential model is documented in full.
    link: https://github.com/Master0fFate/oxidify
    link_text: Read the source
---

<style>
  /* The hero image slot is sized for a square logo; the screenshot needs the
     room. Page-scoped overrides, so the theme stays untouched. */
  .VPHero .image-container {
    width: 100% !important;
    height: auto !important;
    transform: none !important;
  }
  .VPHero .image-src {
    position: relative !important;
    top: auto !important;
    left: auto !important;
    transform: none !important;
    width: 100% !important;
    height: auto !important;
    max-width: 100% !important;
    max-height: none !important;
    padding: 0 !important;
    border-radius: 12px;
    box-shadow: 0 12px 48px rgba(0, 0, 0, 0.45);
  }
  @media (max-width: 959px) {
    .VPHero .image {
      margin: 0 0 24px !important;
    }
  }
</style>
