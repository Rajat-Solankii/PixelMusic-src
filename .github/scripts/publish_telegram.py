"""Posts a finished PixelMusic build to a Telegram channel through MTProto (Pyrofork), as VortexApp does.

The Bot HTTP API caps uploads at 50 MB; MTProto with an api_id/api_hash lets the same bot upload files up to
2 GB, so the Windows, Linux and macOS packages all go up in full. One summary message (version, branch, commits,
each platform's result, a link to the build), then every built file as a reply to it.

Environment: TELEGRAM_API_ID, TELEGRAM_API_HASH, TELEGRAM_BOT_TOKEN, TELEGRAM_CHAT_ID (repository secrets),
optional TELEGRAM_THREAD_ID (a forum topic), VERSION, RESULT_WINDOWS, RESULT_LINUX, RESULT_MACOS, and the
GITHUB_* variables Actions sets. Files: every package under the directory given as the first argument.

Usage: python3 .github/scripts/publish_telegram.py dist
"""

import asyncio
import datetime
import html
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path

MAX_MESSAGE_CHARS = 4096
MAX_UPLOAD = 2000 * 1024 * 1024
PACKAGE_SUFFIXES = ("-Setup.exe", "-portable.zip", ".AppImage", ".tar.gz", ".dmg")

# What each file is for, shown under the summary; matched on the file name
HINTS: list[tuple[str, str]] = [
    ("-Setup.exe", "<b>Setup.exe:</b> Windows installer (recommended)"),
    ("-portable.zip", "<b>portable.zip:</b> Windows, no install"),
    ("x86_64.AppImage", "<b>x86_64 AppImage:</b> Linux PCs"),
    ("aarch64.AppImage", "<b>aarch64 AppImage:</b> Linux on ARM"),
    (".tar.gz", "<b>tar.gz:</b> Linux, unpack and run"),
    ("arm64.dmg", "<b>arm64 dmg:</b> Apple silicon Macs"),
    ("x86_64.dmg", "<b>x86_64 dmg:</b> Intel Macs"),
]

ICONS = {"success": "✅", "failure": "❌", "cancelled": "⏹", "skipped": "⏭"}


def parse_chat_id(raw_chat_id: str) -> int | str:
    """Numeric chat IDs (-100...) become int; t.me links and names become @usernames."""
    cleaned = raw_chat_id.strip()
    lowered = cleaned.lower()
    if "t.me/+" in lowered or "joinchat/" in lowered:
        raise ValueError(
            "Private channels must use the numeric ID (e.g. -1001234567890) in TELEGRAM_CHAT_ID, "
            "not an invite link (t.me/+...)."
        )
    if "t.me/" in lowered:
        handle = cleaned.split("t.me/", 1)[1].strip().strip("/")
        return handle if handle.startswith("@") else f"@{handle}"
    if cleaned.lstrip("-").isdigit():
        return int(cleaned)
    return cleaned


def collect_packages(dist: Path) -> list[Path]:
    return sorted(p for p in dist.rglob("*") if p.is_file() and p.name.endswith(PACKAGE_SUFFIXES))


def commit_lines() -> tuple[list[str], int]:
    """The subjects of this push's commits (the last 10) and how many there were in all."""
    event_path = os.environ.get("GITHUB_EVENT_PATH", "")
    try:
        commits = json.loads(Path(event_path).read_text(encoding="utf-8")).get("commits") or []
    except (OSError, ValueError):
        commits = []
    if commits:
        lines = [f"{c['id'][:7]} {c['message'].splitlines()[0] if c['message'] else ''}" for c in commits[-10:]]
        return lines, len(commits)
    sha = os.environ.get("GITHUB_SHA", "")[:7]
    try:
        subject = subprocess.check_output(["git", "log", "-1", "--format=%s"]).decode("utf-8", "replace").strip()
    except Exception:
        subject = "(no message)"
    return [f"{sha} {subject}"], 1


def commit_author() -> str:
    try:
        author = subprocess.check_output(["git", "log", "-1", "--format=%an"]).decode("utf-8", "replace").strip()
    except Exception:
        author = ""
    return author or os.environ.get("GITHUB_ACTOR", "Unknown")


def size_label(path: Path) -> str:
    return f"{path.stat().st_size / (1024 * 1024):.1f} MB"


def build_message_html(packages: list[Path]) -> str:
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    repo = os.environ.get("GITHUB_REPOSITORY", "")
    sha = os.environ.get("GITHUB_SHA", "")
    run_url = f"{server}/{repo}/actions/runs/{os.environ.get('GITHUB_RUN_ID', '')}"
    commit_url = f"{server}/{repo}/commit/{sha}"
    version = os.environ.get("VERSION", "").strip()
    branch = os.environ.get("GITHUB_REF_NAME", "?")

    lines, total = commit_lines()
    bullets = [f"• {html.escape(line[:180])}" for line in lines]
    if total > len(lines):
        bullets.append(f"… and {total - len(lines)} more")

    results = "   ".join(
        f"{ICONS.get(os.environ.get(var, ''), '❔')} {name}"
        for name, var in (("Windows", "RESULT_WINDOWS"), ("Linux", "RESULT_LINUX"), ("macOS", "RESULT_MACOS"))
    )
    names = [p.name for p in packages]
    hints = [hint for marker, hint in HINTS if any(marker in n for n in names)]
    hints_block = f"\n\n💡 <b>Which file to download?</b>\n<blockquote>{chr(10).join(hints)}</blockquote>" if hints else ""

    prefix = (
        f"🎵 <b>PixelMusic {'v' + html.escape(version) if version else 'build'}</b> 🎵\n\n"
        f"Branch: <code>{html.escape(branch)}</code>\n"
        f"Commit by: {html.escape(commit_author())}\n"
        f"Commit hash: <a href=\"{commit_url}\">#{html.escape(sha[:7] or 'unknown')}</a>\n"
        f"Files: {len(packages)}\n\n"
        f"📝 <b>Changes:</b>\n<blockquote>"
    )
    suffix = (
        f"</blockquote>\n\n"
        f"🛠 <b>Builds:</b>\n{results}\n"
        f"<a href=\"{run_url}\">Build log and all files</a>"
        f"{hints_block}"
    )
    budget = max(200, MAX_MESSAGE_CHARS - len(prefix) - len(suffix))
    kept: list[str] = []
    used = 0
    for bullet in bullets:
        cost = len(bullet) + (1 if kept else 0)
        if used + cost > budget:
            break
        kept.append(bullet)
        used += cost
    return f"{prefix}{chr(10).join(kept) or '• New build'}{suffix}"


def detect_desktop_variant(file_name: str) -> str:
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


def bot_api_call(bot_token: str, method: str, payload: dict) -> dict:
    url = f"https://api.telegram.org/bot{bot_token}/{method}"
    req = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        data = json.loads(resp.read().decode("utf-8"))
    if not data.get("ok"):
        raise RuntimeError(f"Telegram {method} failed: {data}")
    return data["result"]


def resolve_bot_file_id(bot_token: str, chat_id: int | str, message_id: int) -> dict:
    fwd = bot_api_call(
        bot_token,
        "forwardMessage",
        {
            "chat_id": chat_id,
            "from_chat_id": chat_id,
            "message_id": message_id,
            "disable_notification": True,
        },
    )
    temp_msg_id = fwd["message_id"]
    doc = fwd.get("document") or {}
    try:
        bot_api_call(bot_token, "deleteMessage", {"chat_id": chat_id, "message_id": temp_msg_id})
    except Exception as exc:
        print(f"Warning: could not delete temp forwarded message {temp_msg_id}: {exc}", flush=True)
    if not doc.get("file_id"):
        raise RuntimeError(f"forwardMessage did not return document.file_id for message {message_id}")
    return doc


def notify_bot_webhook(worker_url: str, secret: str, payload: dict) -> dict:
    endpoint = f"{worker_url.rstrip('/')}/webhook/release"
    req = urllib.request.Request(
        endpoint,
        data=json.dumps(payload).encode("utf-8"),
        headers={
            "Content-Type": "application/json",
            "X-Webhook-Secret": secret,
            "User-Agent": "PixelMusic-Desktop-Release-CI/1.0",
        },
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", errors="replace")[:300]
        raise RuntimeError(f"Bot webhook HTTP {exc.code}: {detail}") from exc


async def publish(dist: Path) -> None:
    from pyrogram import Client
    from pyrogram.enums import ParseMode

    mode = os.environ.get("MODE", "summary").strip().lower()
    raw_thread_id = os.environ.get("TELEGRAM_THREAD_ID", "").strip()
    thread_id = int(raw_thread_id) if raw_thread_id.isdigit() else None
    bot_token = os.environ["TELEGRAM_BOT_TOKEN"]

    packages = collect_packages(dist)
    for package in packages:
        print(f"Found {package.name} ({size_label(package)})", flush=True)
    too_big = [p for p in packages if p.stat().st_size > MAX_UPLOAD]
    packages_to_send = [p for p in packages if p not in too_big]

    async with Client(
        name="pixelmusic_build_publisher",
        api_id=int(os.environ["TELEGRAM_API_ID"]),
        api_hash=os.environ["TELEGRAM_API_HASH"],
        bot_token=bot_token,
        in_memory=True,
        workers=8,
        max_concurrent_transmissions=4,
        sleep_threshold=60,
    ) as app:
        if mode == "release-webhook":
            admin_ids_raw = os.environ.get("TELEGRAM_ADMIN_IDS", "").strip()
            admin_ids = [int(x.strip()) for x in admin_ids_raw.split(",") if x.strip().isdigit()]
            if not admin_ids:
                print("ERROR: TELEGRAM_ADMIN_IDS is empty; cannot DM release installers to admins.", flush=True)
                sys.exit(1)

            raw_tag = (os.environ.get("TAG") or os.environ.get("VERSION") or "").strip()
            tag = raw_tag if raw_tag.lower().startswith("v") else f"v{raw_tag}"
            is_beta = bool(re.search(r"(alpha|beta|rc\d*|nightly|preview|pre-?release|test)", tag, re.I))
            channel = "desktop-test" if is_beta else "desktop-stable"
            notes_path = os.environ.get("RELEASE_NOTES_PATH", "RELEASE_NOTES.md").strip()
            notes_body = ""
            if notes_path and Path(notes_path).is_file():
                notes_body = Path(notes_path).read_text(encoding="utf-8").strip()

            primary_admin_id = None
            for aid in admin_ids:
                try:
                    bot_api_call(
                        bot_token,
                        "sendMessage",
                        {
                            "chat_id": aid,
                            "text": f"📦 <b>PixelMusic Desktop {html.escape(tag)} ({channel})</b>\nUploading {len(packages_to_send)} installer(s)...",
                            "parse_mode": "HTML",
                            "disable_notification": True,
                        },
                    )
                    if primary_admin_id is None:
                        primary_admin_id = aid
                except Exception as exc:
                    print(f"Warning: could not message admin {aid}: {exc}", flush=True)

            if primary_admin_id is None:
                print("ERROR: None of the configured TELEGRAM_ADMIN_IDS could be messaged by the bot.", flush=True)
                sys.exit(1)

            other_admins = [aid for aid in admin_ids if aid != primary_admin_id]
            print(
                f"Uploading {len(packages_to_send)} installer(s) to primary admin DM {primary_admin_id} "
                f"(and copying by file_id to {other_admins})...",
                flush=True,
            )

            cached_builds: list[dict] = []
            failed: list[str] = []
            for package in packages_to_send:
                size_bytes = package.stat().st_size
                print(f"Uploading {package.name} ({size_label(package)})...", flush=True)
                sent_msg = None
                for attempt in range(1, 4):
                    try:
                        sent_msg = await app.send_document(
                            chat_id=primary_admin_id,
                            document=str(package),
                            file_name=package.name,
                            force_document=True,
                            disable_notification=True,
                        )
                        print(f"Uploaded {package.name} to admin {primary_admin_id} (msg {sent_msg.id})", flush=True)
                        break
                    except Exception as exc:
                        print(f"[Attempt {attempt}/3] Failed uploading {package.name}: {exc}", flush=True)
                        if attempt == 3:
                            failed.append(package.name)
                        else:
                            await asyncio.sleep(5 * attempt)
                if sent_msg is None:
                    continue
                doc = resolve_bot_file_id(bot_token, primary_admin_id, sent_msg.id)
                file_id = doc["file_id"]

                for aid in other_admins:
                    try:
                        bot_api_call(
                            bot_token,
                            "sendDocument",
                            {"chat_id": aid, "document": file_id, "disable_notification": True},
                        )
                        print(f"Copied {package.name} to admin {aid} via file_id", flush=True)
                    except Exception as exc:
                        print(f"Warning: could not copy {package.name} to admin {aid}: {exc}", flush=True)

                variant = detect_desktop_variant(package.name)
                cached_builds.append(
                    {
                        "channel": channel,
                        "variant": variant,
                        "version": tag,
                        "fileId": file_id,
                        "fileName": package.name,
                        "fileSize": doc.get("file_size") or size_bytes,
                        "mimeType": doc.get("mime_type") or "application/octet-stream",
                    }
                )
                print(f"Indexed Bot API file_id for {channel}:{variant} ({tag})", flush=True)

            worker_url = os.environ.get(
                "BOT_WORKER_URL",
                "https://pixelmusic-telegram-bot.rajatsolanki1210.workers.dev",
            ).strip()
            webhook_secret = os.environ.get("RELEASE_WEBHOOK_SECRET", "").strip()
            if not webhook_secret:
                print(
                    "::warning::RELEASE_WEBHOOK_SECRET is not set; installers were sent to admin DMs "
                    "but @thePixelMusicBot was NOT notified to cache/announce them.",
                    flush=True,
                )
            elif cached_builds:
                payload = {
                    "channel": channel,
                    "repo": "Rajat-Solankii/PixelMusic",
                    "tag": tag,
                    "release": {
                        "tag_name": tag,
                        "name": f"PixelMusic {tag}",
                        "body": notes_body,
                        "html_url": f"https://github.com/Rajat-Solankii/PixelMusic/releases/tag/{tag}",
                        "published_at": datetime.datetime.now(datetime.timezone.utc).isoformat().replace("+00:00", "Z"),
                        "prerelease": is_beta,
                    },
                    "cachedBuilds": cached_builds,
                    "skipBroadcast": False,
                }
                result = notify_bot_webhook(worker_url, webhook_secret, payload)
                print(f"Bot webhook response: {json.dumps(result)}", flush=True)
            if failed:
                sys.exit(1)
            return

        chat_id = parse_chat_id(os.environ["TELEGRAM_CHAT_ID"])
        try:
            resolved_chat = await app.get_chat(chat_id)
        except Exception:
            print(
                f"ERROR: Could not resolve Telegram chat {chat_id!r}. Check that the bot is an admin of the "
                "channel with Post Messages permission, or use a public @username.",
                file=sys.stderr,
            )
            raise
        target = resolved_chat.id
        print(f"Resolved channel: {resolved_chat.title} ({target})", flush=True)

        summary = await app.send_message(
            chat_id=target,
            text=build_message_html(packages),
            parse_mode=ParseMode.HTML,
            reply_to_message_id=thread_id,
            disable_web_page_preview=True,
        )
        reply_to = summary.id

        failed: list[str] = []
        for package in packages_to_send:
            print(f"Uploading {package.name} ({size_label(package)})...", flush=True)
            for attempt in range(1, 4):
                try:
                    await app.send_document(
                        chat_id=target,
                        document=str(package),
                        file_name=package.name,
                        reply_to_message_id=reply_to,
                        force_document=True,
                    )
                    print(f"Uploaded {package.name}", flush=True)
                    break
                except Exception as exc:
                    print(f"[Attempt {attempt}/3] Failed uploading {package.name}: {exc}", flush=True)
                    if attempt == 3:
                        failed.append(package.name)
                    else:
                        await asyncio.sleep(5 * attempt)

        missed = [f"{p.name} ({size_label(p)}, over 2 GB)" for p in too_big] + [f"{n} (upload failed)" for n in failed]
        if missed:
            run_url = (
                f"{os.environ.get('GITHUB_SERVER_URL', 'https://github.com')}/{os.environ.get('GITHUB_REPOSITORY', '')}"
                f"/actions/runs/{os.environ.get('GITHUB_RUN_ID', '')}"
            )
            listed = "\n".join(f"• {html.escape(m)}" for m in missed)
            await app.send_message(
                chat_id=target,
                text=f"Not uploaded, download from the build:\n{listed}\n<a href=\"{run_url}\">Open the build's files</a>",
                parse_mode=ParseMode.HTML,
                reply_to_message_id=reply_to,
                disable_web_page_preview=True,
            )

    print(f"Uploaded {len(packages_to_send) - len(failed)} file(s); {len(missed)} only linked", flush=True)
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    asyncio.run(publish(Path(sys.argv[1] if len(sys.argv) > 1 else "dist")))
