#!/usr/bin/env bash
# Installs PixelMusic (a Material 3 Expressive YouTube Music player) on Linux by building it from source:
#
#   ./linux/install.sh                                         # from an already cloned repository
#   PIXELMUSIC_REPO=<git-url> bash linux/install.sh             # clone the sources into ~/.local/share/pixelmusic
#
# What it does: installs system packages (C++ compiler, ALSA/PulseAudio/OpenGL/xkb headers; asks for
# confirmation and the sudo password), installs Rust (rustup, into ~/.cargo, no sudo) and Qt 6.12 (if the
# system Qt is older, downloads it next to the sources), runs cargo build --release and installs the
# ~/.local/bin/pixelmusic command and a menu entry. Running it again updates the app.
# Uninstall: linux/install.sh --uninstall (settings and sign-in are kept).
#
# Variables: PIXELMUSIC_REPO - git URL of the sources, PIXELMUSIC_DIR - where to put them (when the script
# is not run from the repository), PIXELMUSIC_QMAKE - your own qmake6, PIXELMUSIC_YES=1 - no questions,
# PIXELMUSIC_KEEP_BUILD=1 - keep the target/ build directory (faster updates, but +3-5 GB).
set -euo pipefail
PATH_ORIG="$PATH"

APP="pixelmusic"
BIN="$HOME/.local/bin"
APPS="$HOME/.local/share/applications"
ICONS="$HOME/.local/share/icons/hicolor/scalable/apps"
ICONS_PNG="$HOME/.local/share/icons/hicolor/512x512/apps"
QT_VERSION="6.12.0"
RUST_MIN="1.98"

say()  { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31mError:\033[0m %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }
# версия a >= b (через sort -V)
ver_ge() { [ "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -n1)" = "$2" ]; }

# Запуск из репозитория — собираем на месте; иначе — клон в PIXELMUSIC_DIR
# the script lives in linux/; the repository root is one level up
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")/.." 2>/dev/null && pwd || true)"
if [ -n "$SELF_DIR" ] && [ -f "$SELF_DIR/crates/pixelmusic/Cargo.toml" ]; then
    DIR="$SELF_DIR"
    IN_PLACE=1
else
    DIR="${PIXELMUSIC_DIR:-$HOME/.local/share/pixelmusic}"
    IN_PLACE=0
fi

if [ "${1:-}" = "--uninstall" ]; then
    [ "$IN_PLACE" = "1" ] || rm -rf "$DIR"
    rm -f "$BIN/$APP" "$APPS/$APP.desktop" "$ICONS/$APP.svg" "$ICONS_PNG/$APP.png"
    say "PixelMusic removed. Settings (~/.config/pixelmusic), data (~/.local/share/pixelmusic),"
    echo "    cache (~/.cache/pixelmusic), the sign-in in the keyring and Rust (~/.cargo) were kept."
    exit 0
fi

[ "$(uname -s)" = "Linux" ] || fail "This script is for Linux. On Windows use windows/build.ps1 or the installer from the Releases page."
case "$(uname -m)" in
    x86_64) QT_HOST=linux; QT_ARCH=gcc_64 ;;
    aarch64) QT_HOST=linux_arm64; QT_ARCH=gcc_arm64 ;;
    *) fail "Architecture $(uname -m) is not supported: there is no prebuilt Qt for it." ;;
esac
[ "$(id -u)" != "0" ] || fail "Run this as a regular user, without sudo: the password will be asked for when needed."

confirm() {
    [ "${PIXELMUSIC_YES:-}" = "1" ] && return 0
    printf '    Continue? [Y/n] '
    local answer
    read -r answer </dev/tty || answer=n
    case "$answer" in "" | y | Y | д | Д) ;; *) fail "Cancelled." ;; esac
}

# --- Системные пакеты -------------------------------------------------------

has_header() { [ -e "/usr/include/$1" ]; }
has_pc() { have pkg-config && pkg-config --exists "$1"; }

# Qt ищем заранее: скачивать его (а значит, и ставить 7zip для распаковки) нужно, только если в системе нет годного
qt_ok() { [ -x "$1" ] && ver_ge "$("$1" -query QT_VERSION 2>/dev/null || echo 0)" "${QT_VERSION%.*}"; }
# системный Qt годится, только если стоят и QML-модули (qt6-declarative и т. п.)
qt_full() {
    local qml
    qml="$("$1" -query QT_INSTALL_QML 2>/dev/null)" || return 1
    [ -e "$qml/QtQuick/qmldir" ] && [ -e "$qml/QtQuick/Effects/qmldir" ] && [ -e "$qml/Qt/labs/platform/qmldir" ]
}

QMAKE="${PIXELMUSIC_QMAKE:-}"
if [ -z "$QMAKE" ]; then
    for q in "$(command -v qmake6 || true)" /usr/lib/qt6/bin/qmake6 /usr/lib64/qt6/bin/qmake6 /usr/lib/qt6/bin/qmake; do
        if [ -n "$q" ] && qt_ok "$q" && qt_full "$q"; then QMAKE="$q"; break; fi
    done
fi

need=()
[ "$IN_PLACE" = "1" ] || have git || need+=(git)
have curl || need+=(curl)
have c++ || need+=(c++)
have pkg-config || need+=(pkg-config)
have python3 || need+=(python3)
[ -n "$QMAKE" ] || have 7z || have 7zz || need+=(7zip)
# звук: cpal (ALSA) и librespot (PulseAudio)
has_pc alsa || need+=(alsa-dev)
has_pc libpulse || need+=(pulse-dev)
has_header GL/gl.h || need+=(opengl-dev)
has_header xkbcommon/xkbcommon.h || need+=(xkbcommon-dev)
# cxx-qt не линкуется GNU ld.bfd: нужен lld, mold или gold
{ have ld.lld || have ld.mold || have ld.gold; } || need+=(lld)
# WSL has no sound card: sound goes to WSLg's PulseAudio server, and ALSA's "default" reaches it only through the
# pulse plugin (alsa-plugins) and ~/.asoundrc (written below)
WSL=0
{ [ -S /mnt/wslg/PulseServer ] || grep -qi microsoft /proc/version 2>/dev/null; } && WSL=1
if [ "$WSL" = "1" ]; then
    pulse_plugin=0
    for f in /usr/lib/*/alsa-lib/libasound_module_pcm_pulse.so /usr/lib/alsa-lib/libasound_module_pcm_pulse.so \
             /usr/lib64/alsa-lib/libasound_module_pcm_pulse.so; do
        if [ -e "$f" ]; then pulse_plugin=1; fi
    done
    [ "$pulse_plugin" = "1" ] || need+=(alsa-pulse-plugin)
    # the sign-in is kept in a keyring (Secret Service): the launcher starts GNOME Keyring itself on WSL
    { have gnome-keyring-daemon && have dbus-run-session && have dbus-send; } || need+=(keyring)
fi
# lyrics and titles in Hindi, Japanese, Chinese, Korean…: without a font for the script they show as empty boxes
# (a fresh WSL or minimal install has Latin fonts only)
if have fc-list; then
    [ -n "$(fc-list :lang=hi 2>/dev/null)" ] && [ -n "$(fc-list :lang=ja 2>/dev/null)" ] || need+=(fonts)
fi

if [ ${#need[@]} -gt 0 ]; then
    if have pacman; then
        cmd="sudo pacman -S --needed --noconfirm base-devel pkgconf git curl python 7zip alsa-lib libpulse mesa libxkbcommon lld noto-fonts noto-fonts-cjk alsa-plugins gnome-keyring dbus"
    elif have apt-get; then
        sz=7zip
        apt-cache show 7zip >/dev/null 2>&1 || sz=p7zip-full
        cmd="sudo apt-get install -y build-essential pkg-config lld git curl python3 $sz \
libasound2-dev libpulse-dev libgl-dev libegl-dev libxkbcommon-dev libfontconfig1-dev libdbus-1-dev \
libegl1 libxkbcommon-x11-0 libxcb-cursor0 libxcb-icccm4 libxcb-keysyms1 libxcb-shape0 libfontconfig1 libdbus-1-3 fonts-noto-core fonts-noto-cjk libasound2-plugins gnome-keyring dbus-daemon dbus-bin"
    elif have dnf; then
        cmd="sudo dnf install -y gcc-c++ make pkgconf lld git curl python3 7zip alsa-lib-devel pulseaudio-libs-devel \
mesa-libGL-devel mesa-libEGL-devel libxkbcommon-devel libxkbcommon-x11 fontconfig-devel xcb-util-cursor google-noto-sans-devanagari-fonts google-noto-sans-cjk-fonts alsa-plugins-pulseaudio gnome-keyring dbus-daemon dbus-tools"
    elif have zypper; then
        cmd="sudo zypper install -y gcc-c++ make pkg-config lld git curl python3 7zip alsa-devel libpulse-devel \
Mesa-libGL-devel Mesa-libEGL-devel libxkbcommon-devel libxkbcommon-x11-0 fontconfig-devel libxcb-cursor0 noto-sans-devanagari-fonts noto-sans-cjk-fonts alsa-plugins-pulse gnome-keyring dbus-1"
    else
        fail "Missing: ${need[*]}. Install them with your distribution's package manager and run the script again."
    fi
    say "Missing system packages: ${need[*]}"
    echo "    Will run: $cmd"
    confirm
    $cmd
fi

# WSL: ALSA's default device → WSLg's PulseAudio (an existing ~/.asoundrc is the user's own and stays as it is)
if [ "$WSL" = "1" ]; then
    if [ ! -e "$HOME/.asoundrc" ]; then
        cat > "$HOME/.asoundrc" <<'ASOUNDRC'
# PixelMusic install.sh (WSL): ALSA's default device plays through WSLg's PulseAudio
pcm.!default { type pulse }
ctl.!default { type pulse }
ASOUNDRC
        say "WSL: sound goes to WSLg's PulseAudio (~/.asoundrc written)"
    elif ! grep -q pulse "$HOME/.asoundrc"; then
        echo "    WSL: ~/.asoundrc exists without the pulse device; if there is no sound, point ALSA's default at pulse"
    fi
fi

# --- Исходники --------------------------------------------------------------

export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"

if [ "$IN_PLACE" = "1" ]; then
    say "Building from $DIR"
elif [ -d "$DIR/.git" ]; then
    say "Updating PixelMusic in $DIR"
    git -C "$DIR" pull --ff-only --quiet || fail "Could not update $DIR (does it have local changes?). Delete the folder and run the script again."
else
    [ -n "${PIXELMUSIC_REPO:-}" ] || fail "Set the source URL: PIXELMUSIC_REPO=<git-url> bash linux/install.sh (or run the script from the repository)."
    say "Downloading PixelMusic into $DIR"
    mkdir -p "$(dirname "$DIR")"
    git clone --depth 1 --quiet "$PIXELMUSIC_REPO" "$DIR"
fi

# --- Qt 6.12 ----------------------------------------------------------------

QT_PRIVATE=""
if [ -z "$QMAKE" ]; then
    QT_PRIVATE="$DIR/qt/$QT_VERSION/$QT_ARCH"
    say "Qt $QT_VERSION is not installed on the system, downloading it into $QT_PRIVATE (about 250 MB)"
    QMAKE="$(python3 "$DIR/.github/scripts/install_qt.py" --host "$QT_HOST" --version "$QT_VERSION" \
        --addons qtshadertools qtimageformats --out "$QT_PRIVATE" | tail -n1)"
fi
qt_ok "$QMAKE" || fail "Qt ${QT_VERSION%.*}+ not found ($QMAKE). Point to your own: PIXELMUSIC_QMAKE=/path/to/qmake6"
say "Qt $("$QMAKE" -query QT_VERSION): $QMAKE"

# --- Rust -------------------------------------------------------------------

rust_ok() { have cargo && ver_ge "$(rustc --version | awk '{print $2}')" "$RUST_MIN"; }
if ! rust_ok; then
    if have rustup; then
        say "Updating Rust (rustup update stable)"
        rustup update stable --no-self-update
        rustup default stable >/dev/null
    else
        say "Installing Rust with rustup (into ~/.cargo, no sudo)"
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path
    fi
    # shellcheck disable=SC1091
    [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
    rust_ok || fail "Rust $RUST_MIN or later is required (found: $(rustc --version 2>/dev/null || echo none))."
fi
say "$(rustc --version)"

# --- Сборка -----------------------------------------------------------------

say "Building PixelMusic (5-15 minutes the first time)"
# --locked: Cargo.lock держит vergen 9.0.6 (9.1 ломает build-скрипт librespot-core)
(cd "$DIR" && QMAKE="$QMAKE" cargo build --locked --release -p "$APP" --quiet) || fail "Build failed (see the output above)."
mkdir -p "$DIR/bin"
install -m755 "$DIR/target/release/$APP" "$DIR/bin/$APP"
[ "${PIXELMUSIC_KEEP_BUILD:-}" = "1" ] || [ "$IN_PLACE" = "1" ] || rm -rf "$DIR/target"

# --- Запуск: команда и значок в меню ----------------------------------------
# QML и ресурсы exe находит сам: $DIR/src/pixelmusic/qml — вверх от $DIR/bin

mkdir -p "$BIN" "$APPS" "$ICONS" "$ICONS_PNG"
# WSL has no login screen to unlock a keyring: the keyring systemd starts stays locked and empty, so the YouTube
# sign-in could not be saved ("the credential store is locked"). The app gets a D-Bus session of its own in which
# GNOME Keyring logs in with a password made once here (gnome-keyring creates no keyring for an empty one): the
# "login" keyring in ~/.local/share/keyrings is created on the first start and unlocked on every later one.
KEYRING_PASSWORD="$HOME/.local/share/pixelmusic/wsl-keyring"
if [ "$WSL" = "1" ] && [ ! -s "$KEYRING_PASSWORD" ]; then
    mkdir -p "$(dirname "$KEYRING_PASSWORD")"
    (umask 077; head -c 24 /dev/urandom | base64 | tr -d '\n=' > "$KEYRING_PASSWORD")
fi
{
    echo '#!/bin/sh'
    [ -n "$QT_PRIVATE" ] && echo "export LD_LIBRARY_PATH=\"$QT_PRIVATE/lib\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}\""
    if [ "$WSL" = "1" ]; then
        cat <<LAUNCHER
# WSL: a D-Bus session of its own with the login keyring unlocked, so the sign-in is saved (install.sh)
exec dbus-run-session -- sh -c 'gnome-keyring-daemon --login < "\$1" >/dev/null 2>&1; gnome-keyring-daemon --start --components=secrets >/dev/null 2>&1; shift; exec "\$@"' sh "$KEYRING_PASSWORD" "$DIR/bin/$APP" "\$@"
LAUNCHER
    fi
    echo "exec \"$DIR/bin/$APP\" \"\$@\""
} > "$BIN/$APP"
chmod +x "$BIN/$APP"
cp "$DIR/src/pixelmusic/assets/$APP.svg" "$ICONS/$APP.svg"
cp "$DIR/$APP.png" "$ICONS_PNG/$APP.png"
cat > "$APPS/$APP.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=PixelMusic
GenericName=Music Player
GenericName[ru]=Музыкальный плеер
GenericName[pt_BR]=Reprodutor de música
Comment=YouTube Music player in Material 3 Expressive style
Comment[ru]=Плеер YouTube Music в стиле Material 3 Expressive
Comment[pt_BR]=Player do YouTube Music em Material 3 Expressive
Exec=$BIN/$APP %U
Icon=$APP
Terminal=false
Categories=AudioVideo;Audio;Player;
StartupWMClass=$APP
DESKTOP
have update-desktop-database && update-desktop-database "$APPS" >/dev/null 2>&1 || true

say "Done. Launch it from the PixelMusic entry in the application menu or with the command: $APP"
case ":$PATH_ORIG:" in
    *":$BIN:"*) ;;
    *) echo "    If the $APP command is not found, $BIN is not in PATH: run $BIN/$APP or use the menu." ;;
esac
echo "    On first launch, sign in to YouTube Music (Settings → Accounts) to fetch all your playlists and your library."
