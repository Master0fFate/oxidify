---
layout: home
title: Oxidify
description: Archived documentation for Oxidify, a discontinued native Rust music player.
permalink: /
hero:
  name: Oxidify
  text: Project discontinued
  tagline: Oxidify is no longer maintained. The source, releases, and documentation remain available for reference. No compatibility or security updates are planned.
  actions:
    - theme: brand
      text: Unsupported downloads
      link: /download/
    - theme: alt
      text: What is Oxidify?
      link: /what-is-oxidify/
    - theme: alt
      text: Spotifast
      link: https://github.com/crmne/spotifast
    - theme: alt
      text: ytm-rs
      link: https://github.com/grapedjuice/ytm-rs
    - theme: alt
      text: GitHub
      link: https://github.com/Master0fFate/oxidify
  image:
    src: /screenshot.png
    alt: "Oxidify showing the Late night focus playlist with the Now Playing view open, a track playing, and Your Library on the left"
    width: 2131
    height: 1108

features:
  - icon: ⚡
    title: Lightweight
    details: A native binary that starts in well under a second and uses little memory while it runs.
  - icon: 🔊
    title: Spotify Connect
    details: With confirmed Spotify Premium and separate playback approval, play Spotify audio on this computer, gapless and at up to 320 kbps. Control other devices from the same window.
  - icon: 🎧
    title: Alternate local audio
    details: "Import public or unlisted YouTube playlists by link, or bring a track list. Audio streams from third-party recordings, not Spotify. Oxidify labels the source. Follow your account and provider terms."
  - icon: 📚
    title: Library and search
    details: Browse your saved imports, or connect a Spotify app for library and catalogue access. What you can see or edit depends on what Spotify makes available to that app.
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
