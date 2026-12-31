"""Syncs Desktop release builds from https://t.me/PixelMusicApp/11091 (falling back to GitHub Release assets)
to @thePixelMusicBot via /addapk so all Windows, macOS, and Linux installers have proper variant names,
versions, and instant Telegram file_id delivery.

Uses TELEGRAM_API_ID, TELEGRAM_API_HASH, and TELEGRAM_STRING_SESSION (user account that is an admin of
@thePixelMusicBot). Prints zero secrets.
"""

from __future__ import annotations

import asyncio
import json
import os
import re
import sys
import tempfile
import urllib.request
from pathlib import Path

from telethon import TelegramClient
from telethon.sessions import StringSession
from telethon.tl.types import DocumentAttributeFilename

GROUP_ID = -1003765325445  # @PixelMusicApp
TOPIC_ID = 11091           # https://t.me/PixelMusicApp/11091
BOT_USERNAME = "thePixelMusicBot"
GITHUB_REPO = "Rajat-Solankii/PixelMusic"
INSTALLER_EXT_RE = re.compile(r"\.(exe|msi|zip|appimage|deb|rpm|tar\.gz|tgz|dmg|pkg|7z)$", re.I)


def detect_variant(file_name: str) -> str:
    lower = file_name.lower()
    if "sha256" in lower or "checksum" in lower:
        return "checksums"
    if "macos" in lower and ("arm64" in lower or "silicon" in lower):
        return "mac-arm64"
    if "macos" in lower and ("x86_64" in lower or "intel" in lower):
        return "mac-x64"
    if lower.endswith((".dmg", ".pkg")):
        return "macos"
    if "aarch64" in lower and lower.endswith(".appimage"):
        return "linux-arm64"
    if lower.endswith(".appimage"):
        return "linux-appimage"
    if lower.endswith(".deb"):
        return "linux-deb"
    if lower.endswith(".rpm"):
        return "linux-rpm"
    if "linux" in lower and "aarch64" in lower:
        return "linux-arm64-tar"
    if "linux" in lower and "x86_64" in lower:
        return "linux-tar"
    if "portable" in lower and lower.endswith(".zip"):
        return "win-portable"
    if lower.endswith((".exe", ".msi")) or "setup" in lower:
        return "windows"
    return "desktop"


def get_doc_filename(msg) -> str:
    if not msg.document:
        return ""
    for attr in msg.document.attributes:
        if isinstance(attr, DocumentAttributeFilename) and attr.file_name:
            return attr.file_name
    return ""


def fetch_github_release(tag: str) -> dict:
    url = (
        f"https://api.github.com/repos/{GITHUB_REPO}/releases/tags/{tag}"
        if tag
        else f"https://api.github.com/repos/{GITHUB_REPO}/releases/latest"
    )
    headers = {"User-Agent": "PixelMusicSync/1.0", "Accept": "application/vnd.github+json"}
    gh_token = os.environ.get("GH_TOKEN", "").strip()
    if gh_token:
        headers["Authorization"] = f"Bearer {gh_token}"
    req = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read().decode("utf-8"))


async def main() -> None:
    api_id = int(os.environ["TELEGRAM_API_ID"])
    api_hash = os.environ["TELEGRAM_API_HASH"].strip()
    session_str = os.environ["TELEGRAM_STRING_SESSION"].strip()
    requested_tag = os.environ.get("RELEASE_TAG", "").strip()
    allow_github_fallback = os.environ.get("UPLOAD_MISSING_FROM_GITHUB", "true").lower() == "true"

    release = fetch_github_release(requested_tag)
    tag = release["tag_name"]
    is_beta = bool(release.get("prerelease")) or bool(
        re.search(r"(alpha|beta|rc\d*|nightly|preview|pre-?release|test)", tag, re.I)
    )
    channel = "desktop-test" if is_beta else "desktop-stable"
    ver_plain = tag.lstrip("vV")

    expected_assets: dict[str, dict] = {}
    for asset in release.get("assets", []):
        name = asset.get("name", "")
        if not name or not INSTALLER_EXT_RE.search(name):
            continue
        variant = detect_variant(name)
        if variant == "checksums":
            continue
        expected_assets[variant] = asset

    print(f"Target release: {tag} -> channel={channel} ({len(expected_assets)} installers)", flush=True)
    for v, a in expected_assets.items():
        print(f"  expected: {v} -> {a['name']} ({a['size'] / (1024 * 1024):.1f} MB)", flush=True)

    async with TelegramClient(StringSession(session_str), api_id, api_hash) as client:
        me = await client.get_me()
        print(f"Logged in as user id={me.id} is_bot={me.bot}", flush=True)

        # Ensure the bot chat exists in peer cache
        bot_entity = await client.get_entity(BOT_USERNAME)
        group_entity = await client.get_entity(GROUP_ID)

        # Scan recent messages inside forum topic 11091 for matching release documents
        found_by_variant: dict[str, object] = {}
        scanned = 0
        async for msg in client.iter_messages(group_entity, reply_to=TOPIC_ID, limit=120):
            scanned += 1
            if not msg.document:
                continue
            fname = get_doc_filename(msg)
            if not fname or not INSTALLER_EXT_RE.search(fname):
                continue
            variant = detect_variant(fname)
            if variant == "checksums":
                continue
            # Match version cleanly (e.g. "1.5.0" or "v1.5.0")
            if ver_plain.lower() in fname.lower() or tag.lower() in (msg.text or "").lower():
                if variant not in found_by_variant:
                    found_by_variant[variant] = msg
                    print(f"  found in topic {TOPIC_ID}: msg={msg.id} {variant} -> {fname}", flush=True)

        print(f"Scanned {scanned} messages in topic {TOPIC_ID}; matched {len(found_by_variant)}/{len(expected_assets)}", flush=True)

        sent_count = 0
        # 1) Send existing topic 11091 files straight to @thePixelMusicBot with /addapk (zero re-upload!)
        for variant, msg in found_by_variant.items():
            fname = get_doc_filename(msg)
            caption = f"/addapk {channel} {variant} {tag}"
            print(f"Forwarding {variant} ({fname}) from topic {TOPIC_ID} -> @{BOT_USERNAME} ...", flush=True)
            await client.send_file(
                bot_entity,
                msg.media,
                caption=caption,
                force_document=True,
            )
            sent_count += 1
            await asyncio.sleep(1.5)

        # 2) Optional fallback: upload any missing release assets from GitHub straight into topic 11091 + bot
        missing = {v: a for v, a in expected_assets.items() if v not in found_by_variant}
        if missing and allow_github_fallback:
            print(f"Uploading {len(missing)} missing installer(s) from GitHub Release {tag} ...", flush=True)
            with tempfile.TemporaryDirectory() as tmp:
                for variant, asset in missing.items():
                    name = asset["name"]
                    url = asset["browser_download_url"]
                    size_mb = asset["size"] / (1024 * 1024)
                    out_path = Path(tmp) / name
                    print(f"  downloading {name} ({size_mb:.1f} MB) ...", flush=True)
                    req = urllib.request.Request(url, headers={"User-Agent": "PixelMusicSync/1.0"})
                    with urllib.request.urlopen(req, timeout=300) as resp, out_path.open("wb") as f:
                        while True:
                            chunk = resp.read(1024 * 1024)
                            if not chunk:
                                break
                            f.write(chunk)

                    topic_caption = (
                        f"PixelMusic Desktop {tag}\n"
                        f"#{'beta' if is_beta else 'stable'} #{variant}\n"
                        f"{name} · {size_mb:.1f} MB"
                    )
                    print(f"  uploading {name} to topic {TOPIC_ID} ...", flush=True)
                    await client.send_file(
                        group_entity,
                        str(out_path),
                        caption=topic_caption,
                        reply_to=TOPIC_ID,
                        force_document=True,
                        attributes=[DocumentAttributeFilename(file_name=name)],
                    )
                    # Note: because this uploads from a user account (Titan), @thePixelMusicBot auto-indexes it!
                    sent_count += 1
                    await asyncio.sleep(2.0)

        print(f"DONE: synced {sent_count} build(s) for {channel} ({tag}).", flush=True)


if __name__ == "__main__":
    asyncio.run(main())
