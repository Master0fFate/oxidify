# Live Spotify import diagnostics

Leave Oxidify running. From this checkout, run the reader before clicking
**Import** again in **Import from Spotify**. Press Ctrl+C to detach.

```powershell
py -3 -B debug/spotify_import.py
```

On Linux and macOS, use `python3 -B debug/spotify_import.py` instead. The
reader needs Python 3.11 or newer and no third-party packages. It follows
Oxidify's existing log; there is no app setting to enable and no need to
restart a running build that already emits the events you need.

Use `--recent` to read the last 256 KiB once (before restarting Oxidify, which
replaces the log). Use `--json` for JSON Lines instead of the terminal
explanations. If you have a copy of the log or a nonstandard state directory,
pass `--log` with the path to its `oxidify.log` on your machine.

| Platform | Default log |
| --- | --- |
| Windows | `%LOCALAPPDATA%\master0ffate\oxidify\data\oxidify.log` |
| macOS | `~/Library/Application Support/me.master0ffate.oxidify/oxidify.log` |
| Linux | `$XDG_STATE_HOME/oxidify/oxidify.log`, or `~/.local/state/oxidify/oxidify.log` |

## Read a failed import

Look for the stage-specific warning immediately before `playlist/read:
incomplete` or `liked/read: incomplete`. For example:

```text
2026-01-10T01:02:03Z WARN partner_playlist/next_page: invalid_track_row
```

That older-build event means Spotify returned a later page of a playlist,
but Oxidify could not validate one of its track rows. It doesn't identify the
track or the exact field. Current builds give separate codes for unexpected
media types and missing or invalid identity, duration, name, or artist data.
Older builds can also report `track_unavailable` or `track_restriction_present`;
those playback flags no longer block a web import with valid track metadata.
If a revision or snapshot changed, retry once the playlist stops changing.
If the warning persists, share the Oxidify version, the action (open picker,
import, or refresh), and only the reader's output from the attempt.

`partner_*` is the Spotify web-player interface; `api_*` is the Web API used
with the web-import session as a fallback. `fetched` means the Spotify read
passed verification, not that Oxidify saved the playlist locally. The reader
doesn't diagnose developer-app imports, sign-in setup, or recording matches.
An older build may be silent on success. The reader expects the standard
Oxidify log format and normal logging; custom log filters can suppress events. If you've forced log colors on, remove that
override on the next launch so the file uses its default format.

## What attaching does

The reader opens an existing local log read-only. It doesn't attach to process
memory or a browser, start a listener, call Spotify, send app commands, or
change settings. Read size and line length are bounded. Output is rebuilt
from a timestamp, severity, and a fixed list of stage and reason codes. It
never prints raw log lines, track or playlist names or IDs, cookies, tokens,
URLs, or response bodies. It creates no report file unless you redirect its
output yourself.

Run it as the same user as Oxidify, without elevation, and only point it at
a log you trust on a local filesystem. Keep it out of network mounts and
folders that redirect to them. The reader does not authenticate log
entries: a local process that can change the log can insert or remove accepted
events. Review the timestamps before sharing. Do not send the full log for
this import issue.

## Windows sign-in profile location

Use this check for `WSP-location actor=parent scope=ancestor depth=2
policy=untrusted-directory-write-access`. Oxidify stopped before opening the
Spotify sign-in window. Depth 2 means the second directory from the volume
root, not two folders up from `credentials`.

You can check this on v1.2.3 without retrying sign-in. Use the same Windows
user as Oxidify. Don't run as administrator, open any credential files, or
change ownership or permissions.

1. Look up the credentials folder in **Settings → Storage → Sign-in**. In
   Windows PowerShell, the following prints the expected Known Folder-derived
   path for you to compare privately. It does not open the folder. Never share
   either path or the terminal output.

   ```powershell
   $local = [Environment]::GetFolderPath('LocalApplicationData', 'DoNotVerify')
   if ($local) { $local.TrimEnd('\') + '\master0ffate\oxidify\data\credentials' }
   ```

   Report only `matches Known Folder`, `other location`, or `unclear`.
   Matching the Known Folder does not rule out Windows redirection. If you
   are unsure that the first two folders are on a fixed local NTFS drive
   without junctions or other redirects, skip step 2 and report `unavailable`.
2. In File Explorer, open **Properties → Security → Advanced** for the
   second folder below the drive root. For example, on a fictional path
   `D:\Example\Person\AppData\...`, inspect `Person`, not `Example` or
   `credentials`. If Windows asks for elevation or won't show permissions,
   stop. Look for an **Allow** entry whose **Applies to** includes **This
   folder**. Ignore entries for just your own user, SYSTEM, or the built-in
   Administrators group. View permissions without saving changes; close the
   dialogs with **Cancel**. The Explorer-visible rights of interest are
   **Create files / write data**, **Write attributes**, **Write extended
   attributes**, **Delete subfolders and files**, **Delete**, **Change
   permissions**, and **Take ownership**. **Create folders / append data**
   alone isn't a match here.
3. For any visible candidate, share only the principal class (`Everyone`,
   `Authenticated Users`, `built-in Users`, or `other/unclear`), `inherited`
   or `explicit` from the **Inherited from** column, and the relevant rights
   you can see. If there is no visible candidate or no way to tell, say so.
   If you already have the v1.2.3 error, include only the full bracketed
   `WSP-…` diagnostic, including its fields. Don't send screenshots, paths,
   account names, SIDs, full ACLs or logs.

This is a current clue, not proof of the earlier failure or of effective
write access. Explorer may not show raw generic write or generic all flags.
Finding nothing doesn't mean the folder passes Oxidify's policy. To import
without embedded sign-in, paste `Artist - Title` entries or use **Your
Library → Import playlists → From a Spotify export file** if you already
have the export and that option is available.
