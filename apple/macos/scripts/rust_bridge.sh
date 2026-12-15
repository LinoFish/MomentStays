#!/bin/bash
# Production Rust engine and direct Apple codec backend.
rust_arch="${1:-x86_64}"
motionlive_rust_profile="${2:-${MOTIONLIVE_RUST_PROFILE:-release}}"
case "$rust_arch" in
  x86_64) motionlive_rust_target=x86_64-apple-darwin ;;
  arm64) motionlive_rust_target=aarch64-apple-darwin ;;
  *) echo "Unsupported Rust architecture: $rust_arch" >&2; exit 2 ;;
esac
case "$motionlive_rust_profile" in
  release)
    motionlive_profile_args=(--release)
    motionlive_profile_dir=release
    ;;
  dev|debug)
    motionlive_profile_args=(--profile dev)
    motionlive_profile_dir=debug
    ;;
  *)
    motionlive_profile_args=(--profile "$motionlive_rust_profile")
    motionlive_profile_dir="$motionlive_rust_profile"
    ;;
esac
motionlive_host_arch="$(uname -m)"
motionlive_target_dir="${CARGO_TARGET_DIR:-core/target}"
motionlive_target_args=()
if [[ "$rust_arch" == "$motionlive_host_arch" ]]; then
  motionlive_rust_lib="$motionlive_target_dir/$motionlive_profile_dir/libmomentstays_core.a"
else
  motionlive_target_args=(--target "$motionlive_rust_target")
  motionlive_rust_lib="$motionlive_target_dir/$motionlive_rust_target/$motionlive_profile_dir/libmomentstays_core.a"
fi
motionlive_rust_env=(MACOSX_DEPLOYMENT_TARGET=12.0)
if [[ "$rust_arch" == arm64 ]]; then
  source apple/macos/scripts/prepare_universal_rust.sh
  motionlive_rust_env+=("RUSTC=$motionlive_rustc")
fi
env "${motionlive_rust_env[@]}" cargo build --offline --locked \
  "${motionlive_profile_args[@]}" \
  --manifest-path core/Cargo.toml \
  ${motionlive_target_args[@]+"${motionlive_target_args[@]}"} \
  --lib
rust_bridge_flags=(-import-objc-header apple/shared/RustCore.h
  -Xlinker "$motionlive_rust_lib"
  -framework Security -framework SystemConfiguration -lresolv
  -framework CoreFoundation -framework CoreGraphics -framework ImageIO
  -framework CoreMedia -framework AVFoundation -lobjc)
