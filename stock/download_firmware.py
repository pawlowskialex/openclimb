# /// script
# requires-python = ">=3.11"
# dependencies = ["httpx>=0.27"]
# ///
"""Download KICKR CLIMB firmware files Wahoo's server lists for a hardware revision.

Queries the public firmware list endpoint, then downloads each .bin into
--out (default: firmware/ in this repository, where the other tools look for
it). Does not send a serial number.

  uv run stock/download_firmware.py
"""

import argparse
import hashlib
import json
import sys
from pathlib import Path

import httpx

LIST_URL = "https://www.wahooligan.com/api/v1/firmware_update_list_requests"
CLIMB_PRODUCT_TYPE = 34


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--hardware-version", type=int, default=3)
    parser.add_argument("--product-type", type=int, default=CLIMB_PRODUCT_TYPE)
    parser.add_argument("--out", type=Path, default=Path(__file__).resolve().parent.parent / "firmware")
    args = parser.parse_args()

    body = {
        "firmware_update_list_request": {
            "product_type": args.product_type,
            "hardware_version": args.hardware_version,
            "verbose": "true",
        }
    }

    with httpx.Client(timeout=60, follow_redirects=True) as client:
        response = client.post(LIST_URL, json=body, headers={"Accept": "application/json"})
        response.raise_for_status()
        releases = response.json()

        if not releases:
            print(f"Server listed no firmware for product {args.product_type} "
                  f"hardware version {args.hardware_version}.")
            return 1

        args.out.mkdir(parents=True, exist_ok=True)
        (args.out / "releases.json").write_text(json.dumps(releases, indent=2))

        for release in releases:
            version = release.get("version", "unknown")
            url = release.get("file", {}).get("url")
            fallback = release.get("fallback_url")
            if not url:
                print(f"version {version}: no download url, skipping")
                continue

            name = url.rsplit("/", 1)[-1]
            dest_dir = args.out / f"v{version}"
            dest_dir.mkdir(parents=True, exist_ok=True)
            dest = dest_dir / name

            data = fetch(client, url) or (fallback and fetch(client, fallback))
            if not data:
                print(f"version {version}: download failed from both urls")
                continue

            dest.write_bytes(data)
            digest = hashlib.sha256(data).hexdigest()
            print(f"version {version}: {len(data):,} bytes -> {dest}")
            print(f"    sha256 {digest}")

    print(f"\nComment from server for latest: {releases[-1].get('comments', '')!r}")
    return 0


def fetch(client: httpx.Client, url: str) -> bytes | None:
    try:
        response = client.get(url)
        response.raise_for_status()
        return response.content
    except httpx.HTTPError as error:
        print(f"    fetch failed: {error}")
        return None


if __name__ == "__main__":
    sys.exit(main())
