import argparse
import hashlib
import http.client
import json
import re
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from PIL import Image, __version__ as pillow_version


SUCCESS = tuple(f"lab{i:08d}" for i in range(120))
FAILURE = tuple(f"lab{i:08d}" for i in range(140, 160))
IDS = SUCCESS + FAILURE
DELAY_SECONDS = 0.150
ROUTE = re.compile(r"/vi/(lab[0-9]{8})/hqdefault\.jpg\Z")


def digest(data):
    return hashlib.sha256(data).hexdigest()


def json_bytes(value):
    return (json.dumps(value, indent=2, sort_keys=True) + "\n").encode("utf-8")


def generate(root):
    root.mkdir(parents=True, exist_ok=False)
    images = root / "images"
    profile = root / "profile"
    images.mkdir()
    profile.mkdir()
    hashes = {}
    for index, image_id in enumerate(SUCCESS):
        image = Image.new("RGB", (128, 128), "white")
        pixels = image.load()
        for y in range(128):
            for x in range(128):
                cell = (x // 16) + 8 * (y // 16)
                bit = (index >> (cell % 7)) & 1
                invert = ((x // 16 + y // 16) % 2) ^ bit
                pixels[x, y] = (240, 240, 240) if invert else (16, 16, 16)
        path = images / f"{image_id}.jpg"
        image.save(path, format="JPEG", quality=95, subsampling=0, optimize=False, progressive=False)
        hashes[image_id] = digest(path.read_bytes())
    rows = list(SUCCESS) + list(SUCCESS[:20]) + list(FAILURE)
    tracks = []
    for index, image_id in enumerate(rows):
        title = f"Fixture row {index + 1:03d} ({image_id})"
        tracks.append({"title": title, "artist": "Synthetic fixture", "spotify_id": None,
                       "duration_ms": 180000, "selected": {"id": image_id, "title": title,
                       "uploader": "Synthetic fixture", "duration_ms": 180000}})
    playlist = json_bytes([{"id": 990001, "name": "Thumbnail fixture 160", "tracks": tracks}])
    (profile / "demo-local-playlists.json").write_bytes(playlist)
    manifest = {"format": 1, "pillow_version": pillow_version, "delay_ms": 150,
                "playlist_sha256": digest(playlist), "success_image_sha256": hashes,
                "failure_ids": list(FAILURE), "row_ids": rows}
    (root / "manifest.json").write_bytes(json_bytes(manifest))
    print(f"Generated {len(rows)} rows, {len(hashes)} JPEGs and {len(FAILURE)} failure IDs at {root}")
    print(f"Playlist SHA-256: {digest(playlist)}")


def load_images(root):
    manifest = json.loads((root / "manifest.json").read_text(encoding="utf-8"))
    if (manifest.get("format") != 1 or manifest.get("delay_ms") != 150
            or manifest.get("row_ids") != list(SUCCESS) + list(SUCCESS[:20]) + list(FAILURE)
            or manifest.get("failure_ids") != list(FAILURE)
            or set(manifest.get("success_image_sha256", {})) != set(SUCCESS)):
        raise ValueError("Invalid fixture manifest")
    playlist = (root / "profile" / "demo-local-playlists.json").read_bytes()
    if digest(playlist) != manifest["playlist_sha256"]:
        raise ValueError("Playlist hash mismatch; regenerate the fixture")
    result = {}
    for image_id in SUCCESS:
        data = (root / "images" / f"{image_id}.jpg").read_bytes()
        if digest(data) != manifest["success_image_sha256"][image_id]:
            raise ValueError(f"JPEG hash mismatch: {image_id}")
        result[image_id] = data
    return result


class FixtureServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, address, images, log):
        super().__init__(address, Handler)
        self.images = images
        self.log = log
        self.log_lock = threading.Lock()

    def record(self, record):
        with self.log_lock:
            self.log.write(json.dumps(record, sort_keys=True) + "\n")
            self.log.flush()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format, *args):
        pass

    def do_GET(self):
        arrived = time.monotonic_ns()
        match = ROUTE.fullmatch(self.path)
        image_id = match.group(1) if match and match.group(1) in IDS else None
        if image_id in self.server.images:
            status = 200
            body = self.server.images[image_id]
            content_type = "image/jpeg"
            time.sleep(DELAY_SECONDS)
        elif image_id in FAILURE:
            status, body, content_type = 503, b"fixture failure\n", "text/plain"
        else:
            status, body, content_type = 404, b"not found\n", "text/plain"
        delivered = False
        try:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)
            self.wfile.flush()
            delivered = True
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            pass
        finally:
            self.server.record({"arrival_monotonic_ns": arrived, "completion_monotonic_ns": time.monotonic_ns(),
                                "status": status, "synthetic_id": image_id, "write_completed": delivered})


def request(port, path):
    started = time.monotonic_ns()
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        conn.request("GET", path)
        response = conn.getresponse()
        body = response.read()
        return response.status, body, (time.monotonic_ns() - started) / 1_000_000
    finally:
        conn.close()


def smoke(root, log_path):
    images = load_images(root)
    with log_path.open("x", encoding="utf-8") as log:
        server = FixtureServer(("127.0.0.1", 0), images, log)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        port = server.server_address[1]
        try:
            path = f"/vi/{SUCCESS[0]}/hqdefault.jpg"
            with ThreadPoolExecutor(max_workers=2) as pool:
                duplicates = list(pool.map(lambda _: request(port, path), range(2)))
            failure = request(port, f"/vi/{FAILURE[0]}/hqdefault.jpg")
            rejected = request(port, "/not-a-fixture-route")
            for status, body, elapsed in duplicates:
                if status != 200 or body != images[SUCCESS[0]] or elapsed < 130:
                    raise RuntimeError("Success delivery, content or delay check failed")
            if failure[0] != 503 or rejected[0] != 404:
                raise RuntimeError("Failure or rejection check failed")
            print(f"loopback port: {port}")
            print(f"duplicate GETs: status 200, identical JPEG SHA-256 {digest(duplicates[0][1])}, "
                  f"client elapsed ms {duplicates[0][2]:.3f}, {duplicates[1][2]:.3f}")
            print(f"failure GET: status {failure[0]}, client elapsed ms {failure[2]:.3f}")
            print(f"unknown route GET: status {rejected[0]}, client elapsed ms {rejected[2]:.3f}")
            print(f"fixture event log: {log_path}")
            print("These are fixture HTTP delivery times, not application thumbnail readiness.")
        finally:
            server.shutdown()
            server.server_close()
            thread.join()


def main():
    parser = argparse.ArgumentParser(description="Opt-in loopback thumbnail fixture; no upstream fallback")
    commands = parser.add_subparsers(dest="command", required=True)
    create = commands.add_parser("generate")
    create.add_argument("data", type=Path)
    serve = commands.add_parser("serve")
    serve.add_argument("data", type=Path)
    serve.add_argument("--log", type=Path, required=True)
    serve.add_argument("--port", type=int, default=8765)
    check = commands.add_parser("smoke")
    check.add_argument("data", type=Path)
    check.add_argument("--log", type=Path, required=True)
    args = parser.parse_args()
    if args.command == "generate":
        generate(args.data)
    elif args.command == "smoke":
        smoke(args.data, args.log)
    else:
        if not 1 <= args.port <= 65535:
            parser.error("port must be 1..65535")
        images = load_images(args.data)
        with args.log.open("x", encoding="utf-8") as log:
            server = FixtureServer(("127.0.0.1", args.port), images, log)
            print(f"Serving HTTP on 127.0.0.1:{args.port}; log {args.log}", flush=True)
            try:
                server.serve_forever()
            except KeyboardInterrupt:
                pass
            finally:
                server.server_close()


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, RuntimeError) as error:
        print(f"fixture error: {error}", file=sys.stderr)
        sys.exit(1)
