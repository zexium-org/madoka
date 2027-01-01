#!/usr/bin/env bash
# Builds an AppImage from a release build.
# Usage: bash scripts/package-linux-appimage.sh <profile dir, e.g. target/release> <output AppImage>
# The appimagetool binary comes from $APPIMAGETOOL, or is downloaded when unset.
#
# The asset name must not contain the self-update target token
# (`linux-x86_64`); `self_update` picks the first asset whose name contains
# the target, so the portable tar.gz has to stay the only match for a
# portable install. An AppImage install selects this asset by the
# `-linux.AppImage` identifier instead and replaces the `.AppImage` file.
#
# System libraries are not bundled: Madoka-Browser needs the host
# libwebkit2gtk-4.1 and libgtk-3, and the launcher needs a Vulkan 1.4 driver.
set -euo pipefail

profile_dir=${1:?profile directory}
output=${2:?output AppImage}
appdir=$(mktemp -d)/Madoka-Launcher.AppDir
trap 'rm -rf "$(dirname "$appdir")"' EXIT

# The newest `icon.png` that the build script of launcher-app rendered from
# `assets/Madoka.svg`. `.DirIcon` must be a PNG: appimagetool warns that an
# SVG is too hard for file managers and thumbnailers to parse, and a future
# release will refuse to build with one.
icon=$(find "$profile_dir/build" -name icon.png -exec ls -t {} + | sed -n 1p)
test -n "$icon" || { echo "icon.png not found under $profile_dir/build" >&2; exit 1; }

mkdir -p "$appdir/usr/bin" \
  "$appdir/usr/share/applications" \
  "$appdir/usr/share/icons/hicolor/256x256/apps" \
  "$appdir/usr/share/icons/hicolor/scalable/apps"
cp "$profile_dir/Madoka-Launcher" "$profile_dir/Madoka-Browser" "$appdir/usr/bin/"
cp LICENSE README.md "$appdir/usr/share/"
cp assets/Madoka-Launcher.desktop "$appdir/usr/share/applications/"
cp "$icon" "$appdir/usr/share/icons/hicolor/256x256/apps/Madoka-Launcher.png"
cp assets/Madoka.svg "$appdir/usr/share/icons/hicolor/scalable/apps/Madoka-Launcher.svg"
# appimagetool requires these three at the AppDir root.
cp assets/Madoka-Launcher.desktop "$appdir/"
cp "$icon" "$appdir/Madoka-Launcher.png"
ln -s Madoka-Launcher.png "$appdir/.DirIcon"
ln -s usr/bin/Madoka-Launcher "$appdir/AppRun"
chmod -R a+rX "$appdir"

tool=${APPIMAGETOOL:-}
if [ -z "$tool" ]; then
  tool=$(mktemp -d)/appimagetool
  curl -fsSL -o "$tool" \
    https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
  chmod +x "$tool"
fi

# --appimage-extract-and-run avoids needing FUSE on CI runners.
ARCH=x86_64 "$tool" --appimage-extract-and-run "$appdir" "$output"
