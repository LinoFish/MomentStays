#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
: "${PRODUCT_VERSION:?Set PRODUCT_VERSION from scripts/draft_release.py version}"
: "${ARCH:?Set ARCH to the native build architecture}"
test "$(uname -m)" = "$ARCH"

case "$ARCH" in
    x86_64) tool_sha=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 ;;
    aarch64) tool_sha=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158 ;;
    *) echo "Unsupported AppImage architecture: $ARCH" >&2; exit 1 ;;
esac

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

download() {
    curl --fail --silent --show-error --location --retry 3 "$1" --output "$2"
    printf '%s  %s\n' "$3" "$2" | sha256sum --check
}

tool="$work/appimagetool.AppImage"
download "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$ARCH.AppImage" \
    "$tool" "$tool_sha"
chmod +x "$tool"

# Build the MIT type-2 runtime with the distro shared libraries. The stock
# runtime embeds libfuse statically, so it is used only by the build tool.
runtime_commit=8f39b89e2ac31e1640b3d3f7e9a5108e6ce805fa
download "https://codeload.github.com/AppImage/type2-runtime/tar.gz/$runtime_commit" \
    "$work/runtime.tar.gz" c449eb42c2190820872631f5e22f8e15b1e985a36dc4a9e2de3585bb7536c785
mkdir "$work/runtime" "$work/include" "$work/include/squashfuse"
tar -xf "$work/runtime.tar.gz" -C "$work/runtime" --strip-components=1
# Ubuntu ships squashfuse 0.5.2 but omits this private header from the dev package.
download https://raw.githubusercontent.com/vasi/squashfuse/0.5.2/fuseprivate.h \
    "$work/include/squashfuse/fuseprivate.h" 47445b689ffbcaa79527edea87edff823a7b33186b16929ec53b2eacb6b52c08
runtime_src="$work/runtime/src/runtime"
# Remove the marker reserved for statically linked runtimes.
sed '/^  \.static :/,/^  }/d' "$runtime_src/data_sections.ld" > "$work/runtime.ld"
sed '/"  \* musl libc,/,/"Please see /{ /"Please see /!d; }' \
    "$runtime_src/runtime.c" > "$work/runtime.c"
cc -std=gnu99 -Os -D_FILE_OFFSET_BITS=64 "-DGIT_COMMIT=\"$runtime_commit\"" \
    -I"$work/include" -I/usr/include/squashfuse -I/usr/include/fuse3 \
    -Wl,-T,"$work/runtime.ld" "$work/runtime.c" -o "$work/type2-runtime" \
    -pthread -lsquashfuse_ll -lsquashfuse -lfuse3
strip --strip-unneeded "$work/type2-runtime"
# Restore the type-2 identification bytes after strip, as upstream does.
printf 'AI\002' | dd of="$work/type2-runtime" bs=1 seek=8 conv=notrunc status=none

cargo build --release --locked --features linux-native --manifest-path linux/Cargo.toml

appdir="$work/MomentStays.AppDir"
app_id=com.linofish.MomentStays
install -Dm755 linux/target/release/momentstays "$appdir/usr/bin/momentstays"
install -Dm755 linux/appimage/AppRun "$appdir/AppRun"
icon="usr/share/icons/hicolor/scalable/apps/$app_id.svg"
install -Dm644 "linux/data/icons/hicolor/scalable/apps/$app_id.svg" "$appdir/$icon"
ln -s "$icon" "$appdir/$app_id.svg"
install -Dm644 "linux/data/$app_id.metainfo.xml" "$appdir/usr/share/metainfo/$app_id.metainfo.xml"
sed 's/^DBusActivatable=true$/DBusActivatable=false/' "linux/data/$app_id.desktop" > "$appdir/$app_id.desktop"
desktop-file-validate "$appdir/$app_id.desktop"

# Use i18n's executable-relative fallback for AppDir locales.
while IFS= read -r lang; do
    locale="$appdir/usr/share/locale/$lang/LC_MESSAGES"
    mkdir -p "$locale"
    msgfmt --check -o "$locale/momentstays.mo" "linux/po/$lang.po"
done < linux/po/LINGUAS
ln -s zh_TW "$appdir/usr/share/locale/zh_HK"
ln -s share/locale "$appdir/usr/locale"

doc="$appdir/usr/share/doc/momentstays"
mkdir -p "$doc"
cp COPYRIGHT LICENSE THIRD_PARTY_NOTICES.md "$doc/"
sed '/^The AppImage runtime executable contains/,$d' "$work/runtime/LICENSE" > "$doc/AppImage-runtime.LICENSE"

name="MomentStays-$PRODUCT_VERSION-linux-$ARCH.AppImage"
mkdir -p dist
APPIMAGE_EXTRACT_AND_RUN=1 VERSION="$PRODUCT_VERSION" "$tool" --no-appstream \
    --runtime-file "$work/type2-runtime" "$appdir" "$work/$name"
mv "$work/$name" "dist/$name"
