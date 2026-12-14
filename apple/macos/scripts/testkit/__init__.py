"""Test-only helpers for the macOS check scripts.

`jpeg`, `photo` and `hdr` are the former Python `motionlive` reference, kept only to
build fixtures and inspect check outputs. The Python converter is no longer maintained;
the Rust core (`core/`) and the Swift engine (`apple/shared/`) are the implementations.
"""
from pathlib import Path
import sys

SKIP_EXIT_CODE = 77


def require_samples(*paths: Path) -> None:
    """Exit with SKIP_EXIT_CODE when local private fixtures are absent."""
    missing = [str(p) for p in paths if not Path(p).exists()]
    if missing:
        print(f"SKIP: missing local private fixture(s): {', '.join(missing)}")
        sys.exit(SKIP_EXIT_CODE)


def require_first_glob(directory: Path, pattern: str) -> Path:
    """Return the first matching local private fixture, or skip if absent."""
    match = next(Path(directory).glob(pattern), None)
    if match is None:
        print(f"SKIP: missing local private fixture(s): {Path(directory) / pattern}")
        sys.exit(SKIP_EXIT_CODE)
    return match
