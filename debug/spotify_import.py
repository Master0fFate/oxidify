import argparse
import json
import os
import re
import stat
import sys
import time
from pathlib import Path


READ_LIMIT = 256 * 1024
LINE_LIMIT = 512
ANCHOR_LIMIT = 128

RECORD = re.compile(
    rb"\[([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,9})?Z) "
    rb"(INFO|WARN) +oxidify::web_player\] Spotify web import: "
    rb"stage=([a-z_]+)/([a-z_]+) reason=([a-z_]+)\r?"
)

SOURCES = frozenset((
    "playlist", "liked", "library", "partner_library", "api_library",
    "partner_liked", "api_liked", "partner_playlist", "api_playlist",
))
PHASES = frozenset((
    "read", "library_rows", "first_page", "next_page", "verification_page",
    "initial_metadata", "verification_metadata",
))

MESSAGES = {
    "started": "Started reading Spotify.",
    "fetched": "Spotify data passed verification. This does not confirm a local save.",
    "fallback_unavailable": "The partner interface was unavailable; trying the Web API.",
    "fallback_empty": "The partner library was empty; trying the Web API.",
    "fallback_legacy_items": "The current playlist items endpoint was unavailable; trying the older endpoint.",
    "incomplete": "No complete import was returned. Look for an earlier stage-specific warning.",
    "signed_out": "The web import session expired or was retired. Check the web import sign-in.",
    "denied": "Spotify denied the read. Check access to the playlist on Spotify.",
    "rate_limited": "Spotify is rate limiting the read. Wait before retrying.",
    "network": "The read failed at the network layer. Check connectivity and proxy settings.",
    "unavailable": "Spotify's web import interface could not complete this read.",
    "invalid_playlist": "The selected playlist reference did not pass validation.",
    "too_large": "The playlist exceeds the supported import size or page budget.",
    "row_cap_exceeded": "Spotify reported more rows than this read supports.",
    "page_budget_exhausted": "The read exceeded the page budget.",
    "paging_timeout": "The full paging and verification pass timed out.",
    "response_body_exceeds_limit": "The Spotify response exceeded the size limit.",
    "invalid_json": "The response could not be decoded as JSON.",
    "incomplete_auth_renewal": "Web-session renewal did not return the expected data.",
    "unavailable_after_read_started": "An endpoint disappeared after the read started; no partial import was accepted.",
    "unavailable_or_invalid_entries_skipped": "Unavailable or invalid entries were skipped from the library listing.",
    "library_order_unverified": "Some library rows had no usable identity for order verification.",
    "stable_track_identity_missing": "A row could not be identified across the two reads.",
    "duplicate_playlist_occurrence": "Spotify repeated a playlist occurrence identifier.",
    "invalid_track_row": "A track row failed validation. Older builds do not say which field failed.",
    "track_item_missing": "The track row had no usable item or wrapper.",
    "track_type_unrecognized": "The track row did not identify a supported or known skippable media type.",
    "track_unavailable": "Spotify marked the track as unplayable.",
    "track_restriction_present": "Spotify returned a restriction on the track.",
    "track_identity_invalid": "The track identity was missing, malformed, or inconsistent.",
    "track_name_invalid": "The track had no usable name.",
    "track_duration_invalid": "The track had no usable duration.",
    "track_artists_invalid": "The track had missing or malformed artist data.",
    "track_schema_invalid": "The track object did not match the expected schema.",
    "track_skipped_type_conflict": "A local or unsupported media row carried conflicting item data.",
}

for codes, message in (
    ("playlist_revision_changed playlist_snapshot_changed playlist_total_changed "
     "playlist_name_changed page_total_changed ordered_page_identity_changed",
     "The read did not stay consistent across pages or verification. Try again after edits stop."),
    ("invalid_playlist_shape playlist_identity_mismatch invalid_playlist_name "
     "invalid_playlist_revision invalid_playlist_content_shape invalid_playlist_snapshot "
     "invalid_playlist_total invalid_page_object missing_or_invalid_partner_page_object "
     "unexpected_partner_page_type graphql_errors_present invalid_graphql_errors_field "
     "missing_or_invalid_graphql_data",
     "Spotify returned an unexpected response shape or playlist metadata."),
    ("missing_paging_info invalid_page_total invalid_paging_info invalid_page_offset "
     "page_offset_mismatch page_offset_exceeds_total invalid_page_limit "
     "page_limit_exceeds_request zero_page_limit_before_end page_limit_below_minimum_before_end "
     "invalid_page_items page_item_count_mismatch missing_or_invalid_next_link "
     "next_link_not_null_at_end invalid_next_link_url unexpected_next_link_origin "
     "next_link_offset_mismatch",
     "A page failed validation. The reason code identifies which paging check failed."),
):
    MESSAGES.update(dict.fromkeys(codes.split(), message))


def event(line):
    if len(line) > LINE_LIMIT:
        return None
    match = RECORD.fullmatch(line)
    if match is None:
        return None
    stamp, level, source, phase, reason = (field.decode("ascii") for field in match.groups())
    if source not in SOURCES or phase not in PHASES or reason not in MESSAGES:
        return None
    return {"time": stamp, "level": level, "source": source, "phase": phase, "reason": reason}


class LogError(Exception):
    pass


def default_log():
    if os.name == "nt":
        root = os.environ.get("LOCALAPPDATA")
        if not root:
            raise LogError("Set --log to Oxidify's local oxidify.log.")
        return Path(root) / "master0ffate/oxidify/data/oxidify.log"
    if sys.platform == "darwin":
        return Path.home() / "Library/Application Support/me.master0ffate.oxidify/oxidify.log"
    root = Path(os.environ.get("XDG_STATE_HOME", ""))
    return (root if root.is_absolute() else Path.home() / ".local/state") / "oxidify/oxidify.log"


def local_log(path):
    path = path.absolute()
    if path.name != "oxidify.log":
        raise LogError("Select a local file named oxidify.log.")
    if os.name == "nt":
        import ctypes

        if not re.fullmatch(r"[A-Za-z]:", path.drive) or ":" in str(path)[2:]:
            raise LogError("Network and device paths are not supported.")
        if ctypes.windll.kernel32.GetDriveTypeW(str(path.anchor)) not in (2, 3, 6):
            raise LogError("Use a log on a local drive.")
    return path


def regular(info):
    return stat.S_ISREG(info.st_mode) and not (
        getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    )


def open_log(path):
    if not regular(path.lstat()):
        raise LogError("The log must be a regular file, not a link or device.")
    flags = getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    flags |= getattr(os, "O_BINARY", 0)
    file = os.fdopen(os.open(path, os.O_RDONLY | flags), "rb", buffering=0)
    try:
        if not regular(os.fstat(file.fileno())):
            raise LogError("The log must be a regular file, not a link or device.")
    except (OSError, LogError):
        file.close()
        raise
    return file


def anchor_matches(file, offset, anchor):
    if not anchor:
        return True
    file.seek(offset - len(anchor))
    return file.read(len(anchor)) == anchor


class LogReader:
    def __init__(self, recent):
        self.first = True
        self.recent = recent
        self.identity = None
        self.offset = 0
        self.anchor = b""
        self.partial = b""

    def read(self, file):
        info = os.fstat(file.fileno())
        identity = (info.st_dev, info.st_ino)
        offset, anchor, partial = self.offset, self.anchor, self.partial
        if (
            self.identity != identity or info.st_size < offset
            or not anchor_matches(file, offset, anchor)
        ):
            offset = (
                info.st_size if self.first and not self.recent else max(0, info.st_size - READ_LIMIT)
            )
            file.seek(max(0, offset - ANCHOR_LIMIT))
            anchor = file.read(min(offset, ANCHOR_LIMIT))
            partial = None if offset and not anchor.endswith(b"\n") else b""
        self.first = False
        file.seek(offset)
        data = file.read(READ_LIMIT)
        end = offset + len(data)
        if os.fstat(file.fileno()).st_size < end or not anchor_matches(file, offset, anchor):
            self.identity = None
            return
        self.identity = identity
        self.offset = end
        self.anchor = (anchor + data[-ANCHOR_LIMIT:])[-ANCHOR_LIMIT:]
        self.partial = partial
        if partial is None:
            _, newline, data = data.partition(b"\n")
            if not newline:
                return
            partial = b""
        lines = (partial + data).split(b"\n")
        self.partial = lines.pop()
        if len(self.partial) > LINE_LIMIT:
            self.partial = None
        for line in lines:
            record = event(line)
            if record is not None:
                yield record


def display(record, json_lines):
    if json_lines:
        print(json.dumps(record), flush=True)
    else:
        print(
            "{time} {level} {source}/{phase}: {reason} - ".format(**record)
            + MESSAGES[record["reason"]],
            flush=True,
        )


def main():
    parser = argparse.ArgumentParser(description="Read-only live Spotify import diagnostics for Oxidify.")
    parser.add_argument("--log", type=Path, help="Use this local oxidify.log instead of the platform default.")
    parser.add_argument("--recent", action="store_true", help="Read the last 256 KiB once instead of following.")
    parser.add_argument("--json", action="store_true", help="Print only allowlisted event fields as JSON Lines.")
    args = parser.parse_args()
    reader = LogReader(args.recent)
    try:
        path = local_log(args.log or default_log())
        if not args.recent:
            print("Following oxidify.log. Retry the Spotify import, then press Ctrl+C to stop.", file=sys.stderr)
        found = False
        missing = False
        while True:
            try:
                with open_log(path) as file:
                    records = list(reader.read(file))
                missing = False
                for record in records:
                    found = True
                    display(record, args.json)
            except FileNotFoundError:
                if args.recent:
                    print("Oxidify's log was not found. Start Oxidify or select its log with --log.", file=sys.stderr)
                    return 1
                if not missing:
                    print("Waiting for oxidify.log to appear.", file=sys.stderr)
                    missing = True
                reader.first = False
                reader.identity = None
            if args.recent:
                if not found:
                    print("No recognized Spotify web import events in the last 256 KiB.", file=sys.stderr)
                return 0
            time.sleep(0.25)
    except KeyboardInterrupt:
        return 0
    except BrokenPipeError:
        return 1
    except LogError as error:
        print(error, file=sys.stderr)
    except (OSError, RuntimeError, ValueError):
        print("Could not read the local log. Check its location and permissions.", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
