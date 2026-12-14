#!/usr/bin/env python3
"""Enforce LCOV line-coverage gates for Flutter controllers/Dart and Rust crates.

Used both locally and in GitHub Actions PR merge gates (`ci.yml`) for `REQ-QA-002`.
Parses standard `SF:` / `LF:` / `LH:` / `end_of_record` LCOV records with zero
third-party dependencies.
"""

from __future__ import annotations

import argparse
import pathlib
import re
import sys
from dataclasses import dataclass


FLUTTER_GENERATED_PATTERNS = (
    re.compile(r"\.g\.dart$"),
    re.compile(r"\.freezed\.dart$"),
    re.compile(r"(?:^|/)lib/core/ffi/generated/"),
    re.compile(r"(?:^|/)lib/core/ffi/frb_generated"),
    re.compile(r"(?:^|/)lib/core/ffi/rust_ffi_(bindings|loader)\.dart$"),
)

FLUTTER_CONTROLLER_PATTERNS = (
    re.compile(r"(?:^|/)lib/.*_controller\.dart$"),
    re.compile(r"(?:^|/)lib/core/theme/theme_controller\.dart$"),
    re.compile(r"(?:^|/)lib/core/settings/app_settings_controller\.dart$"),
)

RUST_GENERATED_OR_BENCH_PATTERNS = (
    re.compile(r"(?:^|/)crates/docintel-bench/"),
    re.compile(r"frb_generated"),
    re.compile(r"(?:^|/)target/"),
)

RUST_CRITICAL_CRATE_PREFIXES = (
    "crates/docintel-types/",
    "crates/docintel-storage/",
    "crates/docintel-pdf/",
    "crates/docintel-image/",
    "crates/docintel-ai/",
    "crates/docintel-ocr/",
    "crates/docintel-reconstruct/",
    "crates/docintel-core/",
)


@dataclass
class FileCoverage:
    path: str
    lines_found: int
    lines_hit: int

    @property
    def pct(self) -> float:
        if self.lines_found == 0:
            return 100.0
        return (self.lines_hit / self.lines_found) * 100.0


def normalize_path(raw: str) -> str:
    return raw.replace("\\", "/")


def parse_lcov(lcov_path: pathlib.Path) -> list[FileCoverage]:
    if not lcov_path.is_file():
        raise FileNotFoundError(f"LCOV file not found: {lcov_path}")

    records: list[FileCoverage] = []
    current_sf: str | None = None
    lf = 0
    lh = 0
    seen_da: dict[int, int] = {}

    for raw_line in lcov_path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = raw_line.strip()
        if line.startswith("SF:"):
            current_sf = normalize_path(line[3:].strip())
            lf = 0
            lh = 0
            seen_da = {}
        elif line.startswith("DA:") and current_sf is not None:
            parts = line[3:].split(",")
            if len(parts) >= 2:
                try:
                    line_no = int(parts[0])
                    hits = int(parts[1])
                    seen_da[line_no] = max(seen_da.get(line_no, 0), hits)
                except ValueError:
                    pass
        elif line.startswith("LF:") and current_sf is not None:
            try:
                lf = int(line[3:])
            except ValueError:
                pass
        elif line.startswith("LH:") and current_sf is not None:
            try:
                lh = int(line[3:])
            except ValueError:
                pass
        elif line == "end_of_record":
            if current_sf is not None:
                if lf == 0 and seen_da:
                    lf = len(seen_da)
                    lh = sum(1 for v in seen_da.values() if v > 0)
                records.append(FileCoverage(current_sf, lf, lh))
            current_sf = None
            lf = 0
            lh = 0
            seen_da = {}

    return records


def summarize(records: list[FileCoverage]) -> tuple[int, int, float]:
    found = sum(r.lines_found for r in records)
    hit = sum(r.lines_hit for r in records)
    pct = 100.0 if found == 0 else (hit / found) * 100.0
    return hit, found, pct


def matches_any(path: str, patterns: tuple[re.Pattern[str], ...]) -> bool:
    return any(p.search(path) for p in patterns)


def run_flutter_gate(
    records: list[FileCoverage],
    min_controller_pct: float,
    min_overall_pct: float,
) -> int:
    hand_written = [r for r in records if not matches_any(r.path, FLUTTER_GENERATED_PATTERNS)]
    controllers = [r for r in hand_written if matches_any(r.path, FLUTTER_CONTROLLER_PATTERNS)]

    if not hand_written:
        print("[coverage-gate] ERROR: Zero hand-written Dart records found in LCOV.", file=sys.stderr)
        return 1
    if not controllers:
        print("[coverage-gate] ERROR: Zero Riverpod controller files found in LCOV.", file=sys.stderr)
        return 1

    print("[coverage-gate] Flutter Riverpod Controller Coverage:")
    for r in sorted(controllers, key=lambda x: x.path):
        idx = r.path.find("lib/")
        short = r.path[idx:] if idx >= 0 else r.path
        print(f"  - {short:<58} {r.lines_hit:>4}/{r.lines_found:<4} ({r.pct:6.2f}%)")

    c_hit, c_found, c_pct = summarize(controllers)
    o_hit, o_found, o_pct = summarize(hand_written)
    print(
        f"[coverage-gate] Flutter Controllers Total: {c_hit}/{c_found} ({c_pct:.2f}%)"
        f" [min required: {min_controller_pct:.2f}%]"
    )
    print(
        f"[coverage-gate] Flutter Hand-Written Dart: {o_hit}/{o_found} ({o_pct:.2f}%)"
        f" [min required: {min_overall_pct:.2f}%]"
    )

    ok = True
    if c_pct + 1e-9 < min_controller_pct:
        print(
            f"[coverage-gate] FAIL: Flutter controller coverage {c_pct:.2f}% < {min_controller_pct:.2f}%",
            file=sys.stderr,
        )
        ok = False
    if o_pct + 1e-9 < min_overall_pct:
        print(
            f"[coverage-gate] FAIL: Flutter overall coverage {o_pct:.2f}% < {min_overall_pct:.2f}%",
            file=sys.stderr,
        )
        ok = False
    return 0 if ok else 1


def run_rust_gate(
    records: list[FileCoverage],
    min_critical_pct: float,
    min_workspace_pct: float,
) -> int:
    workspace = [r for r in records if not matches_any(r.path, RUST_GENERATED_OR_BENCH_PATTERNS)]
    critical = [
        r for r in workspace if any(prefix in r.path for prefix in RUST_CRITICAL_CRATE_PREFIXES)
    ]

    if not workspace:
        print("[coverage-gate] ERROR: Zero Rust workspace records found in LCOV.", file=sys.stderr)
        return 1

    per_crate: dict[str, list[FileCoverage]] = {}
    for r in workspace:
        m = re.search(r"(?:^|/)crates/([^/]+)/", r.path)
        crate = m.group(1) if m else "other"
        per_crate.setdefault(crate, []).append(r)

    print("[coverage-gate] Rust Crate Line Coverage:")
    for crate in sorted(per_crate):
        hit, found, pct = summarize(per_crate[crate])
        print(f"  - {crate:<28} {hit:>5}/{found:<5} ({pct:6.2f}%)")

    crit_hit, crit_found, crit_pct = summarize(critical)
    ws_hit, ws_found, ws_pct = summarize(workspace)
    print(
        f"[coverage-gate] Rust Critical Crates Total: {crit_hit}/{crit_found} ({crit_pct:.2f}%)"
        f" [min required: {min_critical_pct:.2f}%]"
    )
    print(
        f"[coverage-gate] Rust Workspace Total:       {ws_hit}/{ws_found} ({ws_pct:.2f}%)"
        f" [min required: {min_workspace_pct:.2f}%]"
    )

    ok = True
    if crit_found > 0 and crit_pct + 1e-9 < min_critical_pct:
        print(
            f"[coverage-gate] FAIL: Rust critical crate coverage {crit_pct:.2f}% < {min_critical_pct:.2f}%",
            file=sys.stderr,
        )
        ok = False
    if ws_pct + 1e-9 < min_workspace_pct:
        print(
            f"[coverage-gate] FAIL: Rust workspace coverage {ws_pct:.2f}% < {min_workspace_pct:.2f}%",
            file=sys.stderr,
        )
        ok = False
    return 0 if ok else 1


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify LCOV coverage gates.")
    parser.add_argument("--mode", choices=["flutter", "rust"], required=True)
    parser.add_argument("lcov", type=pathlib.Path)
    parser.add_argument("--min-controller-lines", type=float, default=95.0)
    parser.add_argument("--min-overall-lines", type=float, default=90.0)
    parser.add_argument("--min-critical-lines", type=float, default=85.0)
    parser.add_argument("--min-workspace-lines", type=float, default=80.0)
    args = parser.parse_args()

    records = parse_lcov(args.lcov)
    if args.mode == "flutter":
        return run_flutter_gate(records, args.min_controller_lines, args.min_overall_lines)
    return run_rust_gate(records, args.min_critical_lines, args.min_workspace_lines)


if __name__ == "__main__":
    raise SystemExit(main())
