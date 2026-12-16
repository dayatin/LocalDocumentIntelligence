#!/usr/bin/env python3
"""Black-box QA & Performance verification gate runner."""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]


def run_step(cmd: list[str], cwd: Path = ROOT) -> int:
    env = os.environ.copy()
    if os.name == "nt" and r"C:\flutter\bin" not in env.get("PATH", ""):
        env["PATH"] = r"C:\flutter\bin;" + env.get("PATH", "")
    print(f"$ ({cwd.name}) {' '.join(cmd)}", flush=True)
    return subprocess.run(cmd, cwd=cwd, env=env).returncode


def flutter_cmd() -> str:
    return shutil.which("flutter") or (r"C:\flutter\bin\flutter.bat" if os.name == "nt" else "flutter")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run automated Rust, cargo-deny, Flutter, and fidelity acceptance verification suites."
    )
    parser.add_argument(
        "--suite",
        choices=["quick", "rust", "flutter", "security", "fidelity", "full"],
        default="quick",
        help="quick: offline isolation + flutter analyze; rust: fmt+clippy+workspace test; flutter: analyze+full test; security: deny+offline; fidelity: Stage 14 multi-genre/roundtrip/351p/scalability gates; full: all gates.",
    )
    args = parser.parse_args()

    steps: list[tuple[list[str], Path]] = []
    if args.suite in {"quick", "security", "full"}:
        steps.append((["cargo", "test", "-p", "docintel-core", "--test", "offline_network_isolation", "--locked"], ROOT))
    if args.suite in {"security", "full"}:
        steps.append((["cargo", "deny", "--offline", "check"], ROOT))
    if args.suite in {"rust", "full"}:
        steps.extend(
            [
                (["cargo", "fmt", "--all", "--", "--check"], ROOT),
                (["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"], ROOT),
                (["cargo", "test", "--workspace", "--locked"], ROOT),
            ]
        )
    if args.suite in {"fidelity", "full"}:
        if args.suite == "fidelity":
            steps.extend(
                [
                    (["cargo", "test", "-p", "docintel-core", "--test", "fidelity_qa_gates", "--locked"], ROOT),
                    (["cargo", "test", "-p", "docintel-core", "--test", "visual_roundtrip_qa", "--locked"], ROOT),
                    (["cargo", "test", "-p", "docintel-core", "--test", "stage4_351p_book_acceptance", "--locked"], ROOT),
                    (["cargo", "test", "-p", "docintel-bench", "--locked"], ROOT),
                ]
            )
        steps.extend(
            [
                (["cargo", "run", "--release", "--locked", "-p", "docintel-bench", "--example", "stage14_fidelity_bench"], ROOT),
                ([sys.executable, "scripts/verify_platform_matrix.py"], ROOT),
                ([sys.executable, "scripts/verify_signing_workflow.py"], ROOT),
                ([sys.executable, "scripts/verify_requirements_traceability.py"], ROOT),
            ]
        )
    if args.suite in {"quick", "flutter", "full"}:
        steps.append(([flutter_cmd(), "analyze"], ROOT / "app"))
    if args.suite in {"flutter", "full"}:
        steps.append(([flutter_cmd(), "test", "--timeout", "30s"], ROOT / "app"))

    for cmd, cwd in steps:
        rc = run_step(cmd, cwd)
        if rc != 0:
            return rc
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
