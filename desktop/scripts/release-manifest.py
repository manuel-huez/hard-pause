#!/usr/bin/env python3
"""Writes latest.json, which the app reads to find updates, for the signed release files.

    release-manifest.py <folder with files and .sig> <public key> <tag> <owner/repository>

Checks that each minisign signature names its file and comes from the release key: the
service reads the version from the signed name.
"""

import base64
import datetime
import json
import pathlib
import sys

FILES = {
    "darwin-universal": "HardPause_{}_macos.zip",
    "windows-x86_64": "HardPause_{}_x64-setup.exe",
}


def lines(encoded: str) -> list[str]:
    return base64.b64decode(encoded.strip(), validate=True).decode().splitlines()


def key_id(line: str) -> bytes:
    """Bytes 2 to 9 of a minisign key or signature line."""
    return base64.b64decode(line.strip())[2:10]


def main() -> None:
    folder, public_key, tag, repository = sys.argv[1:]
    version = tag.removeprefix("v")
    key = public_key.strip()
    key = key if key.startswith("RW") else lines(key)[1]
    platforms = {}
    for platform, pattern in FILES.items():
        name = pattern.format(version)
        path = pathlib.Path(folder, name)
        if not path.is_file():
            sys.exit(f"{name} is missing")
        signature = pathlib.Path(folder, f"{name}.sig").read_text().strip()
        text = lines(signature)
        if len(text) < 4 or f"file:{name}" not in text[2].split("\t"):
            sys.exit(f"The update signature does not name {name}")
        if key_id(text[1]) != key_id(key):
            sys.exit(f"{name} was signed with another key than HARD_PAUSE_UPDATE_PUBKEY")
        platforms[platform] = {
            "signature": signature,
            "url": f"https://github.com/{repository}/releases/download/{tag}/{name}",
        }
    manifest = {
        "version": version,
        "notes": f"Hard Pause {version}",
        "pub_date": datetime.datetime.now(datetime.UTC).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platforms": platforms,
    }
    pathlib.Path(folder, "latest.json").write_text(json.dumps(manifest, indent=2) + "\n")


if __name__ == "__main__":
    main()
