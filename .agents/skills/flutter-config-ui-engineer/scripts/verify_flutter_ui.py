#!/usr/bin/env python3
"""Black-box Flutter static analysis and test verification runner."""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
APP_DIR = ROOT / "app"


def flutter_exe() -> str:
    env = shutil.which("flutter")
    if env:
        return env
    win_default = Path(r"C:\flutter\bin\flutter.bat")
    if win_default.exists():
        return str(win_default)
    return "flutter"


def run_flutter(args_list: list[str]) -> int:
    env = os.environ.copy()
    if os.name == "nt" and r"C:\flutter\bin" not in env.get("PATH", ""):
        env["PATH"] = r"C:\flutter\bin;" + env.get("PATH", "")
    cmd = [flutter_exe(), *args_list]
    print(f"$ {' '.join(cmd)}", flush=True)
    return subprocess.run(cmd, cwd=APP_DIR, env=env).returncode


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run flutter analyze and flutter test inside app/ with automatic Windows PATH discovery."
    )
    parser.add_argument(
        "--scope",
        choices=["analyze", "fast", "full"],
        default="fast",
        help="analyze: flutter analyze only; fast: analyze + specified --test-file (or features tests); full: analyze + entire test suite.",
    )
    parser.add_argument("--test-file", default="test/features/", help="Relative path under app/ for --scope fast.")
    args = parser.parse_args()

    rc = run_flutter(["analyze"])
    if rc != 0 or args.scope == "analyze":
        return rc
    if args.scope == "fast":
        return run_flutter(["test", args.test_file, "--timeout", "30s"])
    return run_flutter(["test", "--timeout", "30s"])


if __name__ == "__main__":
    raise SystemExit(main())
