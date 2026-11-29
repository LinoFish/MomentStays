#!/usr/bin/env python3
"""Parity of the iOS batch decisions with the Swift they replaced (item 9 step 3).

Builds apple/ios/scripts/BatchPlanParity.swift with the iOS planning code
(MomentStays/Logic/BatchPlan.swift, Engine/ConversionEngine.swift,
Engine/NativeConversionAdapter.swift), the shared Swift and the Rust bridge,
then runs it on generated folders, brands and real converted media. macOS only.

Usage: python3 apple/ios/scripts/check_batch_plan_parity.py [--skip-build]
"""
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
native = ["RustCore", "CoreMessages", "MotionLive", "PhotoFormat", "BatchEngine", "CoverCandidates", "AndroidExport", "AndroidTransfer"]
sources = [str(ROOT / "apple" / "shared" / (name + ".swift")) for name in native]
sources += [str(ROOT / "apple/shared/tests/TestFixtures.swift")]
sources += [str(ROOT / "apple/ios" / p) for p in
            ["Engine/ConversionEngine.swift", "Engine/NativeConversionAdapter.swift", "MomentStays/Logic/BatchPlan.swift",
             "scripts/BatchPlanParity.swift"]]
binary = ROOT / ".build/gui/ios-batch-plan-parity"
binary.parent.mkdir(parents=True, exist_ok=True)
if "--skip-build" not in sys.argv:
    subprocess.run(["bash", "-c", 'source apple/macos/scripts/rust_bridge.sh x86_64; exec "$@" "${rust_bridge_flags[@]}"', "bash",
                    "xcrun", "swiftc", "-parse-as-library", "-D", "MOTIONLIVE_LIBRARY", "-D", "MOTIONLIVE_NATIVE_ENGINE", "-O",
                    "-target", "x86_64-apple-macosx12.0",
                    "-module-cache-path", "/private/tmp/motionlive-swift-ios-parity-cache", *sources, "-o", str(binary)],
                   cwd=ROOT, check=True)
sys.exit(subprocess.run([str(binary), str(ROOT)], cwd=ROOT, timeout=1800).returncode)
