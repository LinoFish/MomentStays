#!/usr/bin/env python3
"""Live parity of the shared Rust core against Apple system APIs on macOS.

Builds apple/macos/tests/CoreDecisionParityTests.swift with the production
Swift sources and the Rust bridge, then checks Foundation path normalization
and Finder ordering, live CryptoKit SHA-256 photo-time digests, Apple String
Catalog / CoreMessages parity, and AVFoundation track-info parity. macOS only;
no photo-library access.

Usage: python3 apple/macos/scripts/check_core_decisions.py [--skip-build]
"""
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
native = ["RustCore", "CoreMessages", "MotionLive", "PhotoFormat", "BatchEngine", "CoverCandidates", "AndroidExport", "AndroidTransfer"]
sources = [str(ROOT / "apple" / "shared" / (name + ".swift")) for name in native]
sources += [str(ROOT / "apple" / "macos" / "Sources" / (name + ".swift")) for name in
            ["ConversionSettings", "PhotoTimeRepair", "ConversionService", "WorkspaceModel", "DeliveryModels", "PhotoLibraryService"]]
sources.append(str(ROOT / "apple/shared/tests/TestFixtures.swift"))
sources.append(str(ROOT / "apple/macos/tests/CoreDecisionParityTests.swift"))
binary = ROOT / ".build/gui/core-decision-parity"
binary.parent.mkdir(parents=True, exist_ok=True)
if "--skip-build" not in sys.argv:
    subprocess.run(["bash", "-c", 'source apple/macos/scripts/rust_bridge.sh x86_64; exec "$@" "${rust_bridge_flags[@]}"', "bash",
                    "xcrun", "swiftc", "-parse-as-library", "-D", "MOTIONLIVE_LIBRARY", "-O", "-target", "x86_64-apple-macosx12.0",
                    "-module-cache-path", "/private/tmp/motionlive-swift-parity-cache", *sources, "-o", str(binary)],
                   cwd=ROOT, check=True)
sys.exit(subprocess.run([str(binary), str(ROOT)], cwd=ROOT, timeout=1800).returncode)
