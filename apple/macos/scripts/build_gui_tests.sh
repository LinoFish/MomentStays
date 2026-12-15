#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../../.."
mkdir -p .build/gui
rust_profile="${MOTIONLIVE_RUST_PROFILE:-release}"
optimization=(-O -whole-module-optimization)
while [[ $# -gt 0 ]]; do
  case "$1" in
    --fast) rust_profile="release-test"; optimization=(-O); shift ;;
    --help) echo "Usage: $0 [--fast] (default: rust=release, swift=-O -whole-module-optimization)"; exit 0 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done
source apple/macos/scripts/rust_bridge.sh x86_64 "$rust_profile"
echo "Building native-tests (rust=$rust_profile, swift=${optimization[*]})"
xcrun swiftc "${rust_bridge_flags[@]}" -parse-as-library -D MOTIONLIVE_LIBRARY "${optimization[@]}" -target x86_64-apple-macosx12.0 \
  -module-cache-path /private/tmp/motionlive-swift-cache \
  apple/shared/RustCore.swift apple/shared/CoreMessages.swift apple/shared/MotionLive.swift apple/shared/PhotoFormat.swift apple/shared/BatchEngine.swift apple/shared/CoverCandidates.swift apple/shared/AndroidExport.swift apple/shared/AndroidTransfer.swift \
  apple/macos/Sources/ConversionSettings.swift apple/macos/Sources/DeliveryModels.swift apple/macos/Sources/PhotoLibraryService.swift \
  apple/shared/tests/TestFixtures.swift apple/shared/tests/NativeDriver.swift -o .build/gui/native-tests
