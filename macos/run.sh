#!/usr/bin/env bash
# Runs PixelMusic from source on macOS: cargo run --release with Qt 6.
# Arguments are passed to the app: macos/run.sh --new-instance --light
# Add --debug for a debug build.
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "Error: cargo not found. Install Rust: https://rustup.rs" >&2
    exit 1
fi

# Locate Qt 6 qmake: PIXELMUSIC_QMAKE / QMAKE, then PATH, the Qt online installer, Homebrew
QMAKE="${PIXELMUSIC_QMAKE:-${QMAKE:-}}"
if [ -z "$QMAKE" ]; then
    for q in "$(command -v qmake6 || true)" \
             "$(command -v qmake || true)" \
             "$HOME/Qt/6.12.0/macos/bin/qmake6" \
             "$HOME/Qt/6.12.0/macos/bin/qmake" \
             /opt/homebrew/opt/qt/bin/qmake6 \
             /opt/homebrew/opt/qt/bin/qmake \
             /usr/local/opt/qt/bin/qmake6 \
             /usr/local/opt/qt/bin/qmake; do
        if [ -n "$q" ] && [ -x "$q" ]; then
            ver="$("$q" -query QT_VERSION 2>/dev/null || echo 0)"
            if [ "${ver%%.*}" = "6" ]; then
                QMAKE="$q"
                break
            fi
        fi
    done
fi

if [ -z "$QMAKE" ] || [ ! -x "$QMAKE" ]; then
    echo "Error: Qt 6 (qmake6) not found. Set PIXELMUSIC_QMAKE=/path/to/qmake6 or install Qt 6 (brew install qt)." >&2
    exit 1
fi
export QMAKE

# Qt frameworks are found through DYLD_FRAMEWORK_PATH when running from source
QT_LIBS="$("$QMAKE" -query QT_INSTALL_LIBS 2>/dev/null || true)"
if [ -n "$QT_LIBS" ] && [ -d "$QT_LIBS" ]; then
    export DYLD_FRAMEWORK_PATH="$QT_LIBS${DYLD_FRAMEWORK_PATH:+:$DYLD_FRAMEWORK_PATH}"
fi

# the script lives in macos/; the repository root is one level up
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

PROFILE="--release"
APP_ARGS=()
while [ $# -gt 0 ]; do
    case "$1" in
        --debug) PROFILE=""; shift ;;
        --release) PROFILE="--release"; shift ;;
        *) APP_ARGS+=("$1"); shift ;;
    esac
done

exec cargo run --locked ${PROFILE:+$PROFILE} -p pixelmusic -- ${APP_ARGS[@]+"${APP_ARGS[@]}"}
