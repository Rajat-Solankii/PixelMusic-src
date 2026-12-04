#!/usr/bin/env bash
# Posts a finished build to a Telegram channel or group (build.yml, job "telegram"): one message with the branch,
# version, commit(s) and each platform's result, then every built file as a reply. Telegram bots can upload files
# up to 50 MB; a bigger file is listed with a link to the build's artifacts instead.
#
# Environment: TELEGRAM_BOT_TOKEN, TELEGRAM_CHAT_ID (repository secrets), VERSION, RESULT_WINDOWS, RESULT_LINUX,
# RESULT_MACOS (each job's result), plus the GITHUB_* variables Actions sets. Files: every file under $1.
set -euo pipefail

DIST="${1:-dist}"
# TELEGRAM_API: another server in place of Telegram's (local tests only)
API="${TELEGRAM_API:-https://api.telegram.org}/bot${TELEGRAM_BOT_TOKEN}"
LIMIT=$((50 * 1024 * 1024))
RUN_URL="${GITHUB_SERVER_URL}/${GITHUB_REPOSITORY}/actions/runs/${GITHUB_RUN_ID}"
COMMIT_URL="${GITHUB_SERVER_URL}/${GITHUB_REPOSITORY}/commit/${GITHUB_SHA}"
BRANCH="${GITHUB_REF_NAME:-?}"

# HTML-escape for Telegram's parse_mode=HTML
esc() { sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'; }

icon() {
    case "$1" in
        success) echo "✅" ;;
        failure) echo "❌" ;;
        cancelled) echo "⏹" ;;
        skipped) echo "⏭" ;;
        *) echo "❔" ;;
    esac
}

# The commits of this push (first line of each, at most 10); a manual run or a pull request: the head commit
commits=""
if [ -f "${GITHUB_EVENT_PATH:-}" ] && jq -e '.commits | length > 0' "$GITHUB_EVENT_PATH" >/dev/null 2>&1; then
    commits="$(jq -r '.commits[-10:][] | "• \(.id[0:7]) \(.message | split("\n")[0])"' "$GITHUB_EVENT_PATH")"
    total="$(jq -r '.commits | length' "$GITHUB_EVENT_PATH")"
    [ "$total" -gt 10 ] && commits="$commits
… and $((total - 10)) more"
fi
if [ -z "$commits" ]; then
    commits="• ${GITHUB_SHA:0:7} $(git log -1 --format=%s 2>/dev/null || echo "(no message)")"
fi
pusher="${GITHUB_ACTOR:-?}"

text="<b>PixelMusic ${VERSION:-?}</b> · <code>$(printf '%s' "$BRANCH" | esc)</code>
by $(printf '%s' "$pusher" | esc) · <a href=\"${COMMIT_URL}\">${GITHUB_SHA:0:7}</a>

<b>Changes</b>
$(printf '%s' "$commits" | esc)

<b>Builds</b>
$(icon "${RESULT_WINDOWS:-}") Windows   $(icon "${RESULT_LINUX:-}") Linux   $(icon "${RESULT_MACOS:-}") macOS
<a href=\"${RUN_URL}\">Build log and all files</a>"
# Telegram's message limit is 4096 characters
text="${text:0:4000}"

# --form-string: commit messages and the like are sent as text, never read as "@file" or "<file"
reply="$(curl -sS --fail-with-body "${API}/sendMessage" \
    --form-string "chat_id=${TELEGRAM_CHAT_ID}" \
    --form-string "parse_mode=HTML" \
    --form-string "disable_web_page_preview=true" \
    --form-string "text=${text}")"
message_id="$(printf '%s' "$reply" | jq -r '.result.message_id // empty')"
echo "posted the summary (message ${message_id:-?})"

too_big=()
sent=0
while IFS= read -r -d '' file; do
    name="$(basename "$file")"
    size="$(stat -c %s "$file")"
    if [ "$size" -gt "$LIMIT" ]; then
        too_big+=("$name ($((size / 1024 / 1024)) MB)")
        continue
    fi
    echo "uploading $name ($((size / 1024 / 1024)) MB)"
    args=(--form-string "chat_id=${TELEGRAM_CHAT_ID}" --form-string "caption=${name}" -F "document=@${file}")
    [ -n "$message_id" ] && args+=(--form-string "reply_to_message_id=${message_id}")
    if curl -sS --fail-with-body --retry 2 --max-time 600 "${API}/sendDocument" "${args[@]}" >/dev/null; then
        sent=$((sent + 1))
    else
        too_big+=("$name (upload failed)")
    fi
done < <(find "$DIST" -type f \( -name '*.exe' -o -name '*.zip' -o -name '*.AppImage' -o -name '*.tar.gz' -o -name '*.dmg' \) -print0 | sort -z)

if [ "${#too_big[@]}" -gt 0 ]; then
    list="$(printf '• %s\n' "${too_big[@]}" | esc)"
    note="Too big for Telegram (over 50 MB), download from the build:
${list}
<a href=\"${RUN_URL}\">Open the build's files</a>"
    args=(--form-string "chat_id=${TELEGRAM_CHAT_ID}" --form-string "parse_mode=HTML" --form-string "text=${note}")
    [ -n "$message_id" ] && args+=(--form-string "reply_to_message_id=${message_id}")
    curl -sS --fail-with-body "${API}/sendMessage" "${args[@]}" >/dev/null
fi
echo "uploaded ${sent} file(s); ${#too_big[@]} only linked"
