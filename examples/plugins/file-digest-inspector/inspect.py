#!/usr/bin/env python3
"""Official Glimpse Subprocess JSON-RPC Inspector plugin example."""
import hashlib
import json
import os
import sys

MAX_HASH_BYTES = 64 * 1024 * 1024


def main() -> None:
    raw = sys.stdin.readline().strip()
    if not raw:
        return
    req = json.loads(raw)
    if req.get("method") != "inspect_properties":
        print(json.dumps({"status": "error", "message": "unsupported method"}))
        return

    path = req.get("path", "")
    if not path or not os.path.isfile(path):
        print(json.dumps({"status": "properties", "properties": []}))
        return

    size = os.path.getsize(path)
    if size > MAX_HASH_BYTES:
        print(
            json.dumps(
                {
                    "status": "properties",
                    "properties": [
                        {"label": "SHA-256", "value": "Skipped (> 64 MiB)"}
                    ],
                }
            )
        )
        return

    sha256 = hashlib.sha256()
    md5 = hashlib.md5()
    with open(path, "rb") as f:
        while chunk := f.read(1024 * 1024):
            sha256.update(chunk)
            md5.update(chunk)

    print(
        json.dumps(
            {
                "status": "properties",
                "properties": [
                    {"label": "SHA-256", "value": sha256.hexdigest()},
                    {"label": "MD5", "value": md5.hexdigest()},
                ],
            }
        )
    )


if __name__ == "__main__":
    main()
