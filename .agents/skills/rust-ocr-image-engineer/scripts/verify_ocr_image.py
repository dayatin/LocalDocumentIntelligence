#!/usr/bin/env python3
"""Black-box Rust OCR & Image Restoration verification runner."""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]


def run_cmd(cmd: list[str]) -> int:
    print(f"$ {' '.join(cmd)}", flush=True)
    return subprocess.run(cmd, cwd=ROOT).returncode


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run targeted cargo tests for docintel-ocr, docintel-image, docintel-ai, docintel-core, and docintel-ffi."
    )
    parser.add_argument(
        "--scope",
        choices=["fast", "full", "offline"],
        default="fast",
        help="fast: unit/integration tests for ocr+image+ai; full: + docintel-core & docintel-ffi; offline: offline_network_isolation only.",
    )
    args = parser.parse_args()

    if args.scope == "offline":
        return run_cmd(["cargo", "test", "-p", "docintel-core", "--test", "offline_network_isolation", "--locked"])

    crates = ["docintel-image", "docintel-ocr", "docintel-ai"]
    if args.scope == "full":
        crates.extend(["docintel-core", "docintel-ffi"])

    for crate in crates:
        rc = run_cmd(["cargo", "test", "-p", crate, "--locked"])
        if rc != 0:
            return rc
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
