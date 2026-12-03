"""Read the pinned host Rust toolchain version from its single source."""

from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
HOST_TOOLCHAIN_PIN = "verification/toolchain/rust-host.version"
SEMVER = re.compile(r"\d+\.\d+\.\d+")


def host_toolchain(root=ROOT):
    """Return the pinned host Rust version from verification/toolchain/rust-host.version."""
    version = (Path(root) / HOST_TOOLCHAIN_PIN).read_text().strip()
    if not SEMVER.fullmatch(version):
        raise ValueError(f"Invalid host Rust toolchain pin in {HOST_TOOLCHAIN_PIN}: {version!r}")
    return version


def host_cargo(root=ROOT):
    """Return the cargo command prefix for the pinned host Rust toolchain."""
    return ("cargo", "+" + host_toolchain(root))
