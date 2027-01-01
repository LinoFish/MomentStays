#!/usr/bin/env bash
set -euo pipefail

image=$(realpath "$1")
case "$ARCH" in
    x86_64) machine='Advanced Micro Devices X86-64' ;;
    aarch64) machine=AArch64 ;;
    *) echo "Unsupported AppImage architecture: $ARCH" >&2; exit 1 ;;
esac

check_arch() {
    actual=$(LC_ALL=C readelf -h "$1" | sed -n 's/^ *Machine: *//p')
    test "$actual" = "$machine" || { echo "Expected $machine in $1, found $actual" >&2; exit 1; }
    echo "$actual: $1"
}

check_arch "$image"
readelf -d "$image" | grep 'Shared library: \[libfuse3\.so'
"$image" --appimage-version

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
"$image" --appimage-extract
root=squashfs-root
check_arch "$root/usr/bin/momentstays"
test -z "$(find "$root" -name '*.so*' -print)"
test -x "$root/AppRun"
desktop-file-validate "$root/com.linofish.MomentStays.desktop"
for lang in zh_CN zh_TW zh_HK; do
    test -s "$root/usr/locale/$lang/LC_MESSAGES/momentstays.mo"
done

# Start the artifact by absolute path from an unrelated directory, under a
# fresh home and session bus. Require a visible window, not just a live PID.
export HOME="$work/home"
mkdir "$HOME"
LC_ALL=C.UTF-8 GDK_BACKEND=x11 GTK_A11Y=none timeout --kill-after=5 45 \
    xvfb-run -a dbus-run-session -- bash -euc '
    "$1" --appimage-extract-and-run &
    app=$!
    trap '\''kill "$app" 2>/dev/null || true; wait "$app" 2>/dev/null || true'\'' EXIT
    timeout 30 xdotool search --sync --onlyvisible --name "^MomentStays$" getwindowname %@
    gdbus call --session --dest com.linofish.MomentStays --object-path /com/linofish/MomentStays \
        --method org.gtk.Actions.Activate quit "[]" "{}"
    wait "$app"
    trap - EXIT
' bash "$image"
