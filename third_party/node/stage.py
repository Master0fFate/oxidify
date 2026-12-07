import argparse
import hashlib
from pathlib import Path
import shutil
import tempfile
from urllib.request import urlopen
from zipfile import ZipFile


VERSION = "v24.23.0"
ARCHIVES = {
    "x86_64-pc-windows-msvc": ("x64", "7f8cb5585b380e593928948c25f94dedea987f5f5a8d51fbbf3b2a1511cc8772"),
    "aarch64-pc-windows-msvc": ("arm64", "aae1d7736df4a9ba8d29aa4e15690b067f3444d19c1988ffddc9edfa7e9fc348"),
}


def stage(target, output):
    arch, expected = ARCHIVES[target]
    name = f"node-{VERSION}-win-{arch}"
    url = f"https://nodejs.org/dist/{VERSION}/{name}.zip"
    output = output.resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        workspace = Path(temp)
        archive = workspace / "node.zip"
        with urlopen(url, timeout=60) as response, archive.open("wb") as file:
            shutil.copyfileobj(response, file)
        with archive.open("rb") as file:
            actual = hashlib.file_digest(file, "sha256").hexdigest()
        if actual != expected:
            raise ValueError(f"SHA-256 mismatch for {url}: {actual}")
        payload = workspace / "payload"
        payload.mkdir()
        with ZipFile(archive) as zipped:
            for source, dest in (("node.exe", "node.exe"), ("LICENSE", "node-LICENSE.txt")):
                with zipped.open(f"{name}/{source}") as member, (payload / dest).open("wb") as file:
                    shutil.copyfileobj(member, file)
        payload.rename(output)
    print(f"Staged {name} ({actual}) in {output}")


def main():
    parser = argparse.ArgumentParser(description="Stage the pinned Windows Node.js installer payload.")
    parser.add_argument("--target", choices=ARCHIVES, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    stage(args.target, args.output)


if __name__ == "__main__":
    main()
