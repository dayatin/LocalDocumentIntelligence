#!/usr/bin/env python3
"""Black-box git scope drift and stub detector for the Course-Correction Protocol."""

from __future__ import annotations

import argparse
import fnmatch
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
TRACKER = ROOT / "SUBPHASE_TRACKER.md"
STUB_PATTERNS = [
    (re.compile(r"\btodo!\s*\("), "todo!() macro"),
    (re.compile(r"\bunimplemented!\s*\("), "unimplemented!() macro"),
    (re.compile(r"onPressed\s*:\s*\(\)\s*\{\s*\}"), "inert onPressed: () {}"),
]


def changed_files() -> list[str]:
    out = subprocess.check_output(["git", "status", "-uall", "--porcelain"], cwd=ROOT, text=True)
    files: list[str] = []
    for line in out.splitlines():
        if len(line) > 3:
            path = line[3:].strip().split(" -> ")[-1].strip('"')
            files.append(path.replace("\\", "/"))
    return files


def scan_stubs(files: list[str]) -> list[str]:
    hits: list[str] = []
    for rel in files:
        if not rel.endswith((".rs", ".dart")) or "/test/" in rel or rel.startswith("tests/"):
            continue
        p = ROOT / rel
        if not p.is_file():
            continue
        text = p.read_text(encoding="utf-8", errors="ignore")
        for idx, line in enumerate(text.splitlines(), start=1):
            for pat, label in STUB_PATTERNS:
                if pat.search(line):
                    hits.append(f"{rel}:{idx}: {label}")
    return hits


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Audit working-tree changes against SUBPHASE_TRACKER.md target prefixes and detect stubs."
    )
    parser.add_argument("--subphase", metavar="ID", help="Subphase ID in SUBPHASE_TRACKER.md to validate file scope against.")
    parser.add_argument("--scan-stubs", action="store_true", help="Scan modified .rs/.dart non-test files for stubs/inert callbacks.")
    args = parser.parse_args()

    files = changed_files()
    print(f"Modified/untracked files ({len(files)}):")
    target_spec = ""
    if args.subphase and TRACKER.exists():
        for line in TRACKER.read_text(encoding="utf-8").splitlines():
            if line.strip().startswith(f"| `{args.subphase}`"):
                parts = [p.strip() for p in line.split("|")]
                if len(parts) > 5:
                    target_spec = parts[5]
                break

    for rel in files:
        tag = "[UNCHECKED]"
        if target_spec:
            allowed_tokens = [t.strip("` ,;") for t in target_spec.replace("{", "").replace("}", "").split() if "/" in t or "." in t]
            in_scope = rel == "SUBPHASE_TRACKER.md" or any(
                fnmatch.fnmatch(rel, tok)
                or rel.startswith(tok.split("*")[0])
                or tok in rel
                for tok in allowed_tokens
            )
            tag = "[IN-SCOPE]" if in_scope else "[OUT-OF-SCOPE]"
        print(f"  {tag} {rel}")

    if args.scan_stubs:
        stubs = scan_stubs(files)
        print(f"Stub scan hits: {len(stubs)}")
        for h in stubs:
            print(f"  STUB: {h}")
        if stubs:
            return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
