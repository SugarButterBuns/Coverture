#!/usr/bin/env bash
# Builds the native libraries whose upstream build steps only run on Linux/macOS, from
# inside WSL (or any Linux box), and copies the results into the Windows checkout:
#
#   ffmpeg  - static FFmpeg libs for media-lib-decoder-ffmpeg
#             -> media/libraries/decoder_ffmpeg/src/main/jni/ffmpeg/android-libs
#   taglib  - static TagLib package for musikr
#             -> musikr/src/main/cpp/taglib/pkg
#
# Once these exist, Gradle skips the Linux-only steps and the app builds on Windows.
#
# It also patches media/libraries/decoder_ffmpeg/build.gradle so Gradle skips building FFmpeg
# when the libraries already exist. That file is in the upstream `media` submodule, so the
# change can't be committed to this repository; the script re-applies it on fresh checkouts.
#
# Run from Windows (repo root):  wsl.exe -d Ubuntu-24.04 -- bash scripts/build-native-wsl.sh
# Build just one:                 ... bash scripts/build-native-wsl.sh taglib
# Rerun after the ffmpeg or taglib submodule changes.
set -euo pipefail

NDK_REL="r28c"                  # must match ndkVersion 28.2.13676358 in the Gradle files
NDK_REV="28.2.13676358"
FFMPEG_DECODERS=(flac alac)     # same as decoder_ffmpeg/build.gradle
FFMPEG_ANDROID_ABI=21

REPO="$(cd "$(dirname "$0")/.." && pwd)"
NDK_DIR="$HOME/android-ndk-$NDK_REL"
WORK="$HOME/coverture-native"
TARGETS=("${@:-ffmpeg taglib}")
TARGETS=(${TARGETS[*]})

echo "== Repo: $REPO"
echo "== Building: ${TARGETS[*]}"

install_tools() {
    local need=()
    for tool in make gcc g++ unzip curl git cmake rsync; do
        command -v "$tool" >/dev/null || need+=("$tool")
    done
    if ((${#need[@]})); then
        echo "== Installing: ${need[*]}"
        local sudo=""; [[ $EUID -ne 0 ]] && sudo="sudo"
        $sudo apt-get update -q
        $sudo apt-get install -y -q build-essential unzip curl git cmake rsync
    fi
}

install_ndk() {
    # The Windows NDK can't run here; the build scripts need the Linux toolchain.
    if [[ ! -f "$NDK_DIR/source.properties" ]]; then
        echo "== Downloading Android NDK $NDK_REL for Linux"
        local tmp; tmp="$(mktemp -d)"
        curl -fL --progress-bar -o "$tmp/ndk.zip" \
            "https://dl.google.com/android/repository/android-ndk-$NDK_REL-linux.zip"
        unzip -q "$tmp/ndk.zip" -d "$HOME"
        rm -rf "$tmp"
    fi
    grep -q "Pkg.Revision = $NDK_REV" "$NDK_DIR/source.properties" ||
        { echo "NDK at $NDK_DIR is not $NDK_REV"; exit 1; }
}

# Resolve a submodule's git dir from its .git file (which holds a Windows path).
submodule_gitdir() {
    local dir="$1" gitdir
    gitdir="$(sed -n 's/^gitdir: //p' "$dir/.git" | tr -d '\r')"
    case "$gitdir" in
        [A-Za-z]:*) wslpath -u "$gitdir" ;;
        /*) echo "$gitdir" ;;
        *) echo "$dir/$gitdir" ;;
    esac
}

build_ffmpeg() {
    local jni="$REPO/media/libraries/decoder_ffmpeg/src/main/jni"
    local work="$WORK/ffmpeg"
    local src="$work/src/main/jni/ffmpeg"

    # The Windows checkout uses CRLF line endings, which break FFmpeg's configure
    # script, so build from a clean clone of the local submodule repo.
    local gitdir commit
    gitdir="$(submodule_gitdir "$jni/ffmpeg")"
    commit="$(git -c safe.directory='*' --git-dir="$gitdir" rev-parse HEAD)"
    echo "== FFmpeg commit $commit"
    rm -rf "$work"
    mkdir -p "$work/src/main/jni"
    git -c safe.directory='*' -c core.autocrlf=false clone -q --no-checkout "$gitdir" "$src"
    git -C "$src" -c core.autocrlf=false checkout -q "$commit"
    tr -d '\r' < "$jni/build_ffmpeg.sh" > "$work/src/main/jni/build_ffmpeg.sh"

    bash "$work/src/main/jni/build_ffmpeg.sh" "$work/src/main" "$NDK_DIR" linux-x86_64 \
        "$FFMPEG_ANDROID_ABI" "${FFMPEG_DECODERS[@]}"

    # Copy the libraries and the headers configure generated (e.g. libavutil/avconfig.h)
    # back into the Windows checkout, where CMake looks for them.
    rm -rf "$jni/ffmpeg/android-libs"
    cp -r "$src/android-libs" "$jni/ffmpeg/android-libs"
    (cd "$src" && git ls-files --others -- '*.h') | while read -r header; do
        mkdir -p "$jni/ffmpeg/$(dirname "$header")"
        cp "$src/$header" "$jni/ffmpeg/$header"
    done
    echo "== FFmpeg done:"
    find "$jni/ffmpeg/android-libs" -name '*.a' | sed "s|$jni/ffmpeg/||"
}

build_taglib() {
    local cpp="$REPO/musikr/src/main/cpp"
    local work="$WORK/taglib"

    # C++ and CMake don't mind CRLF, so a plain copy (minus old build output) is enough.
    rm -rf "$work"
    mkdir -p "$work"
    rsync -a --exclude '/taglib/build' --exclude '/taglib/pkg' --exclude '.git' \
        "$cpp/taglib" "$cpp/android.toolchain.cmake" "$work/"
    tr -d '\r' < "$cpp/build_taglib.sh" > "$work/build_taglib.sh"

    bash "$work/build_taglib.sh" "$work" "$NDK_DIR"

    rm -rf "$cpp/taglib/pkg"
    cp -r "$work/taglib/pkg" "$cpp/taglib/pkg"
    echo "== TagLib done:"
    find "$cpp/taglib/pkg" -name '*.a' | sed "s|$cpp/taglib/||"
}

patch_ffmpeg_gradle() {
    # Upstream's assembleFfmpeg task refuses to configure on Windows before checking for
    # prebuilt libraries. Insert an early "already built, skip" check (idempotent).
    local file="$REPO/media/libraries/decoder_ffmpeg/build.gradle"
    if grep -q "Coverture:" "$file"; then
        return
    fi
    echo "== Patching decoder_ffmpeg/build.gradle for Windows builds"
    local block
    block='    // Coverture: if the libraries were already built (e.g. by scripts/build-native-wsl.sh),\n    // skip this task before the Windows check below rejects the build.\n    if (new File("$projectDir/src/main/jni/ffmpeg/android-libs").exists()) {\n        enabled = false\n        return\n    }\n'
    sed -i "/^task assembleFfmpeg(type: Exec) {\r\?\$/a\\
$block" "$file"
    grep -q "Coverture:" "$file" || { echo "Could not patch $file"; exit 1; }
}

install_tools
install_ndk
patch_ffmpeg_gradle
for target in "${TARGETS[@]}"; do
    case "$target" in
        ffmpeg) build_ffmpeg ;;
        taglib) build_taglib ;;
        *) echo "Unknown target: $target (expected ffmpeg or taglib)"; exit 1 ;;
    esac
done
echo "== All done."
