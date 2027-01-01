#!/bin/bash
set -euo pipefail
export MACOSX_DEPLOYMENT_TARGET=12.0
cd "$(dirname "$0")/../../.."
mkdir -p .build/gui dist
architectures=(x86_64 arm64)
definitions=(-D MOTIONLIVE_LIBRARY)
optimization=(-Osize -whole-module-optimization)
rust_profile="${MOTIONLIVE_RUST_PROFILE:-release}"
fast_mode=0
diagnostics_mode=0
app="dist/MomentStays.app"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --universal) architectures=(x86_64 arm64); shift ;;
    --arm64) architectures=(arm64); shift ;;
    --x86_64) architectures=(x86_64); shift ;;
    --host) architectures=("$(uname -m)"); shift ;;
    --fast) fast_mode=1; rust_profile="release-test"; shift ;;
    --diagnostics) diagnostics_mode=1; definitions+=(-D UI_DIAGNOSTICS); app=".build/gui/preview/MomentStays.app"; shift ;;
    --help) echo "Usage: $0 [--universal | --arm64 | --x86_64 | --host] [--fast] [--diagnostics] (default: Universal .app)"; exit 0 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done
if [[ $diagnostics_mode -eq 1 ]]; then
  optimization=(-Onone)
elif [[ $fast_mode -eq 1 ]]; then
  optimization=(-Osize)
fi
linker_flags=()
if [[ $diagnostics_mode -eq 0 ]]; then
  linker_flags=(-Xlinker -dead_strip)
fi
sources=(apple/shared/RustCore.swift apple/shared/CoreMessages.swift apple/shared/BatchEngine.swift
  apple/macos/Sources/ConversionSettings.swift apple/macos/Sources/PhotoTimeRepair.swift apple/macos/Sources/ConversionService.swift apple/macos/Sources/WorkspaceModel.swift apple/macos/Sources/DeliveryModels.swift apple/macos/Sources/PhotoLibraryService.swift apple/macos/Sources/SystemSharingService.swift
  apple/macos/Sources/InterfaceSupport.swift apple/macos/Sources/ExportSettingsView.swift apple/macos/Sources/MotionPreview.swift apple/macos/Sources/PhotoTimelineView.swift apple/macos/Sources/PhotoQueueView.swift apple/macos/Sources/WorkspaceView.swift apple/macos/Sources/ReportView.swift
  apple/macos/Sources/PhotosLibraryPicker.swift apple/macos/Sources/MacPlatformServices.swift apple/macos/Sources/UISnapshotSupport.swift apple/macos/Sources/AppIconAppearance.swift apple/macos/Sources/AboutControls.swift apple/macos/Sources/App.swift)
if [[ ${#architectures[@]} -gt 1 ]]; then
  source apple/macos/scripts/prepare_universal_rust.sh
  export RUSTC="$motionlive_rustc"
fi
binaries=()
for arch in "${architectures[@]}"; do
  source apple/macos/scripts/rust_bridge.sh "$arch" "$rust_profile"
  echo "Building macOS 12 app: $arch (rust=$rust_profile, swift=${optimization[*]})"
  xcrun swiftc -parse-as-library "${definitions[@]}" "${optimization[@]}" -target "$arch-apple-macosx12.0" \
    -module-cache-path "/private/tmp/motionlive-gui-swift-cache-$arch" "${sources[@]}" "${rust_bridge_flags[@]}" \
    ${linker_flags[@]+"${linker_flags[@]}"} \
    -o ".build/gui/MomentStays-$arch"
  if [[ $diagnostics_mode -eq 0 ]]; then
    xcrun strip -x ".build/gui/MomentStays-$arch"
  fi
  binaries+=(".build/gui/MomentStays-$arch")
done
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
if [[ ${#binaries[@]} -eq 1 ]]; then
  cp "${binaries[0]}" "$app/Contents/MacOS/MomentStays"
else
  xcrun lipo -create "${binaries[@]}" -output "$app/Contents/MacOS/MomentStays"
fi
cp apple/macos/packaging/Info.plist "$app/Contents/Info.plist"
cp apple/macos/packaging/Workbench.en.json "$app/Contents/Resources/Workbench.en.json"
for language in en zh-Hans zh-Hant zh; do
  rm -rf "$app/Contents/Resources/$language.lproj"
  cp -R "apple/macos/packaging/$language.lproj" "$app/Contents/Resources/$language.lproj"
done
cp apple/macos/packaging/UPGRADING.txt "$app/Contents/Resources/UPGRADING.txt"
cp apple/macos/packaging/使用说明.txt "$app/Contents/Resources/使用说明.txt"
cp LICENSE COPYRIGHT THIRD_PARTY_NOTICES.md "$app/Contents/Resources/"
icon_src="apple/macos/packaging/Icon.swift"
icon_light=".build/gui/AppIcon.icns"
icon_dark=".build/gui/AppIconDark.icns"
if [[ ! -f "$icon_light" || ! -f "$icon_dark" || "$icon_src" -nt "$icon_light" || "$icon_src" -nt "$icon_dark" ]]; then
  xcrun swiftc -module-cache-path /private/tmp/motionlive-swift-cache "$icon_src" -o .build/gui/make-icon
  .build/gui/make-icon .build/gui/AppIcon.iconset light
  .build/gui/make-icon .build/gui/AppIconDark.iconset dark
  iconutil -c icns .build/gui/AppIcon.iconset -o "$icon_light"
  iconutil -c icns .build/gui/AppIconDark.iconset -o "$icon_dark"
fi
cp "$icon_light" "$app/Contents/Resources/AppIcon.icns"
cp "$icon_dark" "$app/Contents/Resources/AppIconDark.icns"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
echo "Created $app (${architectures[*]}); no ZIP or DMG generated."
