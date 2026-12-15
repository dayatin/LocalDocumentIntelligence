#!/usr/bin/env python3
"""Black-box Rust Reconstruction & PDF Synthesis verification runner."""

from __future__ import annotations

import argparse
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]


def run_cmd(cmd: list[str]) -> int:
    print(f"$ {' '.join(cmd)}", flush=True)
    return subprocess.run(cmd, cwd=ROOT).returncode


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run cargo clippy and test verification for docintel-reconstruct and docintel-pdf."
    )
    parser.add_argument(
        "--scope",
        choices=["fast", "full"],
        default="fast",
        help="fast: docintel-reconstruct + docintel-pdf tests; full: + clippy -D warnings & docintel-ffi.",
    )
    args = parser.parse_args()

    crates = ["docintel-reconstruct", "docintel-pdf"]
    if args.scope == "full":
        crates.append("docintel-ffi")
        rc = run_cmd(["cargo", "clippy", "-p", "docintel-reconstruct", "-p", "docintel-pdf", "--all-targets", "--", "-D", "warnings"])
        if rc != 0:
            return rc

    for crate in crates:
        rc = run_cmd(["cargo", "test", "-p", crate, "--locked"])
        if rc != 0:
            return rc
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
