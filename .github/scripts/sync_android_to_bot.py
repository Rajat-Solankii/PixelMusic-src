"""Syncs the latest Android Stable and Beta/Test APKs from @PixelMusicApp Telegram topics
(preferring Telegram's newest builds, with optional fallback to ianshulyadav/PixelMusic GitHub Releases)
directly to @thePixelMusicBot via /addapk so APKs remain strictly Telegram-only.

Does NOT post anything into public Telegram topics when forwarding to @thePixelMusicBot.
Prints zero secrets.
"""

from __future__ import annotations

import asyncio
import json
import os
import re
import tempfile
import urllib.request
from pathlib import Path

from telethon import TelegramClient
from telethon.sessions import StringSession
from telethon.tl.functions.messages import GetForumTopicsRequest
from telethon.tl.types import DocumentAttributeFilename

GROUP_ID = -1003765325445  # @PixelMusicApp
STABLE_TOPIC_ID = 2457     # Download Apk
TEST_TOPIC_ID = 2          # Beta-Release Apk
BOT_USERNAME = "thePixelMusicBot"
ANDROID_GITHUB_REPO = "ianshulyadav/PixelMusic"
BETA_RE = re.compile(r"(#test\b|#beta\b|#alpha\b|\balpha\b|\bbeta\b|\brc\d*\b|\bnightly\b|\bpreview\b|\bpre-?release\b|\btest\b)", re.I)
VER_RE = re.compile(r"\bv?(\d+\.\d+(?:\.\d+)?(?:-[a-z0-9.]+)?)\b", re.I)


def detect_variant(file_name: str) -> str:
    lower = file_name.lower()
    if "arm64-v8a" in lower or "arm64" in lower:
        return "arm64-v8a"
    if "armeabi-v7a" in lower or "armeabi" in lower or "armv7" in lower:
        return "armeabi-v7a"
    if "universal" in lower:
        return "universal"
    if "vivo" in lower:
        return "vivo"
    if "x86_64" in lower or "x86-64" in lower:
        return "x86_64"
    if "wearos" in lower or "wear-os" in lower:
        return "wearos"
    return "universal"


def get_doc_filename(msg) -> str:
    if not msg.document:
        return ""
    for attr in msg.document.attributes:
        if isinstance(attr, DocumentAttributeFilename) and attr.file_name:
            return attr.file_name
    return ""


def extract_version(text: str) -> str:
    m = VER_RE.search(text or "")
    if not m:
        return "latest"
    raw = m.group(1)
    return raw if raw.lower().startswith("v") else f"v{raw}"


def fetch_github_releases() -> list[dict]:
    url = f"https://api.github.com/repos/{ANDROID_GITHUB_REPO}/releases?per_page=10"
    headers = {"User-Agent": "PixelMusicSync/1.0", "Accept": "application/vnd.github+json"}
    gh_token = os.environ.get("GH_TOKEN", "").strip()
    if gh_token:
        headers["Authorization"] = f"Bearer {gh_token}"
    req = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read().decode("utf-8"))


async def send_github_fallback(client: TelegramClient, bot_entity, channel: str, release: dict) -> int:
    tag = release["tag_name"]
    assets = [a for a in release.get("assets", []) if a.get("name", "").lower().endswith(".apk")]
    if not assets:
        print(f"  No APK assets in GitHub release {tag}", flush=True)
        return 0
    sent = 0
    with tempfile.TemporaryDirectory() as tmp:
        for asset in assets:
            name = asset["name"]
            variant = detect_variant(name)
            size_mb = asset["size"] / (1024 * 1024)
            out_path = Path(tmp) / name
            print(f"  downloading {channel} {variant}: {name} ({size_mb:.1f} MB) ...", flush=True)
            req = urllib.request.Request(
                asset["browser_download_url"],
                headers={"User-Agent": "PixelMusicSync/1.0"},
            )
            with urllib.request.urlopen(req, timeout=300) as resp, out_path.open("wb") as f:
                while True:
                    chunk = resp.read(1024 * 1024)
                    if not chunk:
                        break
                    f.write(chunk)
            caption = f"/addapk {channel} {variant} {tag}"
            print(f"  uploading {channel} {variant} ({name}) -> @{BOT_USERNAME} ...", flush=True)
            await client.send_file(
                bot_entity,
                str(out_path),
                caption=caption,
                force_document=True,
                attributes=[DocumentAttributeFilename(file_name=name)],
            )
            sent += 1
            await asyncio.sleep(1.5)
    return sent


async def main() -> None:
    api_id = int(os.environ["TELEGRAM_API_ID"])
    api_hash = os.environ["TELEGRAM_API_HASH"].strip()
    session_str = os.environ["TELEGRAM_STRING_SESSION"].strip()
    use_github_fallback = os.environ.get("FALLBACK_GITHUB", "true").lower() == "true"

    async with TelegramClient(StringSession(session_str), api_id, api_hash) as client:
        me = await client.get_me()
        print(f"Logged in as user id={me.id} is_bot={me.bot}", flush=True)

        bot_entity = await client.get_entity(BOT_USERNAME)
        group_entity = await client.get_entity(GROUP_ID)

        # List forum topics in @PixelMusicApp for full visibility
        topic_titles: dict[int, str] = {}
        try:
            res = await client(
                GetForumTopicsRequest(
                    peer=group_entity,
                    offset_date=None,
                    offset_id=0,
                    offset_topic=0,
                    limit=50,
                )
            )
            for t in res.topics:
                if hasattr(t, "id") and hasattr(t, "title"):
                    topic_titles[t.id] = t.title
                    print(f"  topic {t.id}: {t.title}", flush=True)
        except Exception as exc:
            print(f"  (could not list forum topics: {exc})", flush=True)

        async def collect_topic_batch(topic_id: int, label: str) -> dict[str, tuple[object, str]]:
            apks: list[tuple[object, str]] = []
            all_msgs: list[object] = []
            async for msg in client.iter_messages(group_entity, reply_to=topic_id, limit=80):
                all_msgs.append(msg)
                if msg.document:
                    fname = get_doc_filename(msg)
                    if fname.lower().endswith(".apk"):
                        apks.append((msg, fname))
            if not apks:
                print(f"{label} topic {topic_id}: 0 APKs found.", flush=True)
                return {}

            print(f"{label} topic {topic_id}: found {len(apks)} recent APK message(s):", flush=True)
            for msg, fname in apks[:12]:
                print(f"  candidate: msg={msg.id} date={msg.date} file={fname} text={(msg.text or '')[:80]!r}", flush=True)

            newest_date = apks[0][0].date
            # Try to find a version label in the newest APK or nearby announcement text in the same topic
            inferred_ver = extract_version(f"{apks[0][0].text or ''} {apks[0][1]}")
            if inferred_ver == "latest":
                for m in all_msgs[:20]:
                    if m.text and abs((newest_date - m.date).total_seconds()) <= 48 * 3600:
                        v = extract_version(m.text)
                        if v != "latest":
                            inferred_ver = v
                            break

            print(f"{label} topic {topic_id}: newest={apks[0][1]} date={newest_date} inferred_ver={inferred_ver}", flush=True)
            selected: dict[str, tuple[object, str]] = {}
            for msg, fname in apks:
                # Take the full release batch uploaded within 24h of the newest APK
                if (newest_date - msg.date).total_seconds() > 24 * 3600:
                    continue
                variant = detect_variant(fname)
                if variant not in selected:
                    ver = extract_version(f"{msg.text or ''} {fname}")
                    if ver == "latest":
                        ver = inferred_ver
                    selected[variant] = (msg, ver)
                    print(f"  selected {label}: msg={msg.id} {variant} {ver} -> {fname}", flush=True)
            return selected

        test_apks = await collect_topic_batch(TEST_TOPIC_ID, "test")
        stable_apks = await collect_topic_batch(STABLE_TOPIC_ID, "stable")

        # Forward found Telegram APKs directly to @thePixelMusicBot (zero re-upload!)
        sent_stable = 0
        for variant, (msg, ver) in stable_apks.items():
            fname = get_doc_filename(msg)
            caption = f"/addapk stable {variant} {ver}"
            print(f"Forwarding stable {variant} ({fname}, {ver}) -> @{BOT_USERNAME}", flush=True)
            await client.send_file(bot_entity, msg.media, caption=caption, force_document=True)
            sent_stable += 1
            await asyncio.sleep(1.5)

        sent_test = 0
        for variant, (msg, ver) in test_apks.items():
            fname = get_doc_filename(msg)
            caption = f"/addapk test {variant} {ver}"
            print(f"Forwarding test {variant} ({fname}, {ver}) -> @{BOT_USERNAME}", flush=True)
            await client.send_file(bot_entity, msg.media, caption=caption, force_document=True)
            sent_test += 1
            await asyncio.sleep(1.5)

        # Fallback to ianshulyadav/PixelMusic GitHub releases for any missing stable variants
        # (e.g. arm64-v8a / armeabi-v7a / x86_64 when topic 2457 only has universal + vivo),
        # or for beta only if topic 2 had 0 APKs.
        if use_github_fallback:
            releases = [r for r in fetch_github_releases() if not r.get("draft")]
            stable_rel = next((r for r in releases if not r.get("prerelease") and not BETA_RE.search(r.get("tag_name", ""))), None)
            if stable_rel:
                missing_assets = [
                    a for a in stable_rel.get("assets", [])
                    if a.get("name", "").lower().endswith(".apk")
                    and detect_variant(a["name"]) not in stable_apks
                ]
                if missing_assets:
                    print(f"Uploading {len(missing_assets)} missing stable APK(s) from GitHub {stable_rel['tag_name']} -> @{BOT_USERNAME}", flush=True)
                    partial_rel = {**stable_rel, "assets": missing_assets}
                    sent_stable += await send_github_fallback(client, bot_entity, "stable", partial_rel)
            if sent_test == 0:
                beta_rel = next((r for r in releases if r.get("prerelease") or BETA_RE.search(r.get("tag_name", ""))), None)
                if beta_rel:
                    print(f"No beta APKs in topic {TEST_TOPIC_ID}; uploading from GitHub {beta_rel['tag_name']} -> @{BOT_USERNAME}", flush=True)
                    sent_test = await send_github_fallback(client, bot_entity, "test", beta_rel)

        print(f"DONE: synced stable={sent_stable} test={sent_test} APK(s) to @{BOT_USERNAME}.", flush=True)


if __name__ == "__main__":
    asyncio.run(main())
