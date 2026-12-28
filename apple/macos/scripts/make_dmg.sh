#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../../.."
requested_arch=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch)
      if [[ $# -lt 2 ]]; then
        echo "Missing value for --arch (expected: arm64, x86_64, or universal)" >&2
        exit 2
      fi
      requested_arch="$2"
      shift 2
      ;;
    --help)
      echo "Usage: $0 [--arch arm64|x86_64|universal]"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done
app="dist/MomentStays.app"
test -d "$app"
version=$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$app/Contents/Info.plist")
archs=$(xcrun lipo -archs "$app/Contents/MacOS/MomentStays")
case "$archs" in
  x86_64) detected_arch=x86_64; platform=macos-x86_64 ;;
  arm64) detected_arch=arm64; platform=macos-arm64 ;;
  *x86_64*arm64*|*arm64*x86_64*) detected_arch=universal; platform=universal ;;
  *) echo "Unsupported architectures: $archs" >&2; exit 2 ;;
esac
if [[ -n "$requested_arch" ]]; then
  case "$requested_arch" in
    arm64|x86_64|universal) ;;
    *) echo "Unsupported --arch value: $requested_arch (expected: arm64, x86_64, or universal)" >&2; exit 2 ;;
  esac
  if [[ "$requested_arch" != "$detected_arch" ]]; then
    echo "Architecture mismatch: --arch $requested_arch requested, but $app contains $archs" >&2
    exit 2
  fi
fi
name="MomentStays-$version-$platform"
codesign --verify --deep --strict "$app"
mkdir -p .build/gui
export PYTHONPATH="$PWD/.build/dmg-tools${PYTHONPATH:+:$PYTHONPATH}"
if ! python3 -c 'import ds_store, mac_alias' 2>/dev/null; then
  echo "Install packaging tools: python3 -m pip install --target .build/dmg-tools -r apple/macos/packaging/dmg-requirements.txt" >&2
  exit 1
fi
work=$(mktemp -d "$PWD/.build/gui/dmg-work.XXXXXX")
staging="$work/root"
dmg_mount=""
cleanup() {
  if [[ -n "$dmg_mount" ]]; then hdiutil detach "$dmg_mount" >/dev/null || hdiutil detach -force "$dmg_mount" >/dev/null; fi
  rm -rf "$work"
}
trap cleanup EXIT
mkdir -p "$staging/.background"
ditto "$app" "$staging/MomentStays.app"
ln -s /Applications "$staging/Applications"
xcrun swiftc -module-cache-path /private/tmp/motionlive-swift-cache apple/macos/packaging/DmgBackground.swift -o .build/gui/dmg-background
.build/gui/dmg-background "$staging/.background/installer.png"
hdiutil create -volname "MomentStays $version" -fs HFS+ -srcfolder "$staging" -ov -format UDRW "$work/installer-rw.dmg"
hdiutil attach -readwrite -noverify -noautoopen -nobrowse -plist "$work/installer-rw.dmg" > "$work/attach.plist"
dmg_mount=$(python3 - "$work/attach.plist" <<'PY'
import plistlib,sys
with open(sys.argv[1],'rb') as file:
    print(next(item['mount-point'] for item in plistlib.load(file)['system-entities'] if 'mount-point' in item))
PY
)
python3 apple/macos/packaging/dmg_layout.py "$dmg_mount"
cp "$app/Contents/Resources/AppIcon.icns" "$dmg_mount/.VolumeIcon.icns"
SetFile -a C "$dmg_mount"
hdiutil detach "$dmg_mount"
dmg_mount=""
hdiutil convert "$work/installer-rw.dmg" -format UDZO -imagekey zlib-level=9 -o "dist/$name.dmg" -ov
ditto -c -k --sequesterRsrc --keepParent "$app" "dist/$name.zip"
(
  cd dist
  shopt -s nullglob
  artifacts=("MomentStays-$version-"*.zip "MomentStays-$version-"*.dmg)
  IFS=$'\n' sorted=($(printf '%s\n' "${artifacts[@]}" | LC_ALL=C sort))
  unset IFS
  LC_ALL=C shasum -a 256 "${sorted[@]}" > SHA256SUMS.txt
)
echo "Created dist/$name.dmg and dist/$name.zip"
