---
title: Create a Spotify App
description: Set up the Client ID you need to sign in to Oxidify.
nav_order: 4
---

{% include discontinued.md %}

## What you need

A Spotify app is a free registration that lets Oxidify ask Spotify to
connect to your account. Spotify requires the account that creates the
registration to have Premium. The **?** next to **Spotify Client ID**
on the sign-in screen has the same steps as this page.
[Spotify's app requirements](https://developer.spotify.com/documentation/web-api/concepts/quota-modes).

## Create the app and sign in

1. Open the Spotify dashboard and sign in. Choose **Create app**.
   You can call it **Oxidify** and use **Connect my Spotify account to
   Oxidify** as the description. If you already have a Spotify app, open
   its settings and continue below. [Open Spotify's dashboard](https://developer.spotify.com/dashboard).
2. In Oxidify's help panel, choose **Copy address**. Paste it into
   **Redirect URIs** in Spotify and click **Add**. This is how your browser gets back to
   Oxidify after you approve access.

   ```text
   http://127.0.0.1:8989/login
   ```

3. If you're creating an app, select **Web API** and accept Spotify's
   terms. Save your changes.
4. Copy the **Client ID** from the app's page and paste it into the
   **Spotify Client ID** field on Oxidify's sign-in screen. Keep the Client
   Secret private. Choose **Continue to Spotify**, approve access in your
   browser, then return to Oxidify.

## If you get stuck

- **You only want to import playlists.** You don't need to connect an app.
  See [Use Oxidify with Spotify Free](https://github.com/Master0fFate/oxidify#use-oxidify-with-spotify-free).
- **Spotify says the address doesn't match.** Open your app's settings in
  the dashboard. Choose **Check setup** in Oxidify, use **Copy address**,
  and replace the saved redirect address. Save before you try again.
  [Spotify's rules for redirect addresses](https://developer.spotify.com/documentation/web-api/concepts/redirect_uri).
- **The browser worked, but Spotify blocked Oxidify.** Open your app in
  Spotify's dashboard and go to **Settings** → **User Management**. Check
  that the email listed there matches the one on your Spotify Account page.
  The owner can add a missing account and must have active Spotify Premium.
  If the browser used a different Spotify account, sign out in the browser
  before trying again. [How to add an account](https://developer.spotify.com/documentation/web-api/concepts/quota-modes#adding-a-user-to-your-apps-allowlist).
- **The browser stays closed.** Choose **Open sign-in page** or **Copy link**
  in Oxidify.

## Switch to a different Spotify app

Oxidify can reopen saved sign-ins while Spotify accepts them, including
shared sign-ins from older versions. To switch apps, open **Settings** →
**Account** and choose **Sign out**. Enter the new app's Client ID on the
sign-in screen.

## What Spotify makes available

Spotify gives personal apps access through Development Mode. Some Spotify
playlists may be missing, and Spotify only supplies complete track lists
for playlists you own or can edit as a collaborator. Spotify also restricts some
artist pages, including the list of an artist’s top tracks.
[Spotify's Development Mode changes](https://developer.spotify.com/documentation/web-api/tutorials/february-2026-migration-guide).

Spotify Connect playback on this computer has its own approval and
requires Oxidify to confirm the listener's Premium plan. Spotify omits
the plan from profiles returned to personal apps, so some accounts may
be offered alternate local audio. [How Oxidify connects]({{ "/how-it-connects/" | relative_url }}).
