#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Window test of the AppImage: builds target/appimage/openrigcue-x86_64.AppImage from the current source first
# (the test never runs anything else, and a failed build stops it), then runs that exact file in a sealed
# window: bubblewrap with no network, no devices, an empty home and runtime directory, on its own Xvfb display.
# Nothing reaches the desktop, devices, audio or the network.
#
# The session reads command files from <out>/q: each <name>.sh runs in order with DISPLAY set to the test display
# (xdotool, import), its output lands in <name>.sh.out and the file is renamed <name>.sh.done. A file named STOP
# ends the session. Screenshots go wherever the commands write them; /var/work is <out>.
# <out>/build.txt records the commit, build time and SHA-256 of the AppImage under test.
#
# usage: scripts/appimage-window-test.sh <out-directory>
# environment:
#   OPENRIGCUE_BUILD_IMAGE  container image that builds the AppImage (default: localhost/openrigcue-build-1.89)
#   OPENRIGCUE_TEST_SCREEN  size of the test display (default: 1500x950)
set -euo pipefail

out=${1:?usage: scripts/appimage-window-test.sh <out-directory>}
root=$(cd "$(dirname "$0")/.." && pwd)
image=${OPENRIGCUE_BUILD_IMAGE:-localhost/openrigcue-build-1.89}
screen=${OPENRIGCUE_TEST_SCREEN:-1500x950}
appimage=$root/target/appimage/openrigcue-x86_64.AppImage

mkdir -p "$out/q"
out=$(cd "$out" && pwd)

echo "==> building the AppImage from $(git -C "$root" rev-parse --short HEAD)$(git -C "$root" diff --quiet || echo ' + uncommitted changes')"
rm -f "$appimage"
podman run --rm -v "$root":/src:Z -w /src \
    -e APPIMAGE_RUNTIME_FILE=/src/target/native-deps/appimage-runtime-x86_64 \
    "$image" packaging/appimage/build-appimage.sh
[[ -x $appimage ]] || { echo "the AppImage was not built" >&2; exit 1; }
cp "$appimage" "$out/app.AppImage"
{
    echo "commit: $(git -C "$root" rev-parse HEAD)$(git -C "$root" diff --quiet || echo ' + uncommitted changes')"
    echo "built: $(date -r "$appimage" '+%F %T')"
    echo "sha256: $(sha256sum "$appimage" | cut -d' ' -f1)"
} > "$out/build.txt"
cat "$out/build.txt"

echo "$screen" > "$out/screen"
cat > "$out/session.sh" <<'EOF'
set -u
cp /var/work/app.AppImage /tmp/app; chmod +x /tmp/app
export HOME=/tmp/h XDG_RUNTIME_DIR=/tmp/r XDG_CONFIG_HOME=/tmp/h/.config XDG_DATA_HOME=/tmp/h/.local/share
export XDG_CACHE_HOME=/tmp/h/.cache TMPDIR=/tmp LANG=en_US.UTF-8
unset LC_ALL LC_MESSAGES DBUS_SESSION_BUS_ADDRESS WAYLAND_DISPLAY
mkdir -p /tmp/h/.config /tmp/h/.local/share /tmp/h/.cache /tmp/r /tmp/x; chmod 700 /tmp/r
cd /tmp/x && /tmp/app --appimage-extract > /dev/null 2>&1
export __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json __GLX_VENDOR_LIBRARY_NAME=mesa
Xvfb :99 -screen 0 "$(cat /var/work/screen)x24" -nolisten tcp > /dev/null 2>&1 &
sleep 2
export DISPLAY=:99 GDK_BACKEND=x11 WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 WEBKIT_DISABLE_COMPOSITING_MODE=1
export LIBGL_ALWAYS_SOFTWARE=1 NO_AT_BRIDGE=1
/tmp/x/squashfs-root/AppRun run > /var/work/app-stdout.log 2>&1 &
echo started > /var/work/ready
while true; do
  for f in /var/work/q/*.sh; do
    [ -e "$f" ] || continue
    bash "$f" > "$f.out" 2>&1
    mv "$f" "$f.done"
  done
  [ -e /var/work/q/STOP ] && break
  sleep 0.3
done
pkill -f squashfs-root; pkill Xvfb
EOF

echo "==> running the AppImage in the sealed window (commands: $out/q)"
exec bwrap --unshare-all --ro-bind / / --tmpfs /tmp --tmpfs /run --tmpfs /var --dir /var/work --bind "$out" /var/work \
    --dev /dev --proc /proc --die-with-parent bash /var/work/session.sh
