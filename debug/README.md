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
