#!/usr/bin/env python3
"""Black-box tracker & subphase-gate orchestrator for SUBPHASE_TRACKER.md."""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
TRACKER = ROOT / "SUBPHASE_TRACKER.md"
ROW_RE = re.compile(r"^\|\s*`([^`]+)`\s*\|\s*([^|]+?)\s*\|\s*`?([A-Z_]+)`?\s*\|\s*([^|]+?)\s*\|\s*([^|]+?)\s*\|")


def parse_rows(text: str) -> list[dict[str, str]]:
    rows: list[dict[str, str]] = []
    for line in text.splitlines():
        m = ROW_RE.match(line.strip())
        if not m or m.group(1) == "ID":
            continue
        rows.append(
            {
                "id": m.group(1).strip(),
                "task": m.group(2).strip(),
                "status": m.group(3).strip(),
                "skill": m.group(4).strip(),
                "targets": m.group(5).strip(),
            }
        )
    return rows


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Inspect SUBPHASE_TRACKER.md state and enforce the single-subphase execution gate."
    )
    parser.add_argument("--status", action="store_true", help="Print status counts and all tracked rows.")
    parser.add_argument("--next", action="store_true", help="Show the next NOT_STARTED subphase and active blockers.")
    parser.add_argument("--check-gate", metavar="ID", help="Verify subphase ID is eligible to start (no IN_PROGRESS overlap).")
    args = parser.parse_args()

    if not TRACKER.exists():
        print(f"ERROR: {TRACKER} not found", file=sys.stderr)
        return 1

    rows = parse_rows(TRACKER.read_text(encoding="utf-8"))
    in_prog = [r for r in rows if r["status"] == "IN_PROGRESS"]
    blocked = [r for r in rows if r["status"] == "BLOCKED"]

    if args.check_gate:
        target = next((r for r in rows if r["id"] == args.check_gate), None)
        if target is None:
            print(f"ERROR: subphase '{args.check_gate}' not found", file=sys.stderr)
            return 2
        if in_prog and in_prog[0]["id"] != args.check_gate:
            print(f"GATE BLOCKED: subphase '{in_prog[0]['id']}' is still IN_PROGRESS", file=sys.stderr)
            return 3
        print(f"GATE OK: {target['id']} [{target['status']}] -> {target['skill']} | targets: {target['targets']}")
        return 0

    if args.next:
        if in_prog:
            print(f"ACTIVE IN_PROGRESS: {in_prog[0]['id']} ({in_prog[0]['task']})")
        elif blocked:
            print(f"BLOCKED: {blocked[0]['id']} ({blocked[0]['task']})")
        nxt = next((r for r in rows if r["status"] == "NOT_STARTED"), None)
        if nxt:
            print(f"NEXT ELIGIBLE: {nxt['id']} — {nxt['task']} ({nxt['skill']})")
        else:
            print("ALL TRACKED SUBPHASES COMPLETE")
        return 0

    counts: dict[str, int] = {}
    for r in rows:
        counts[r["status"]] = counts.get(r["status"], 0) + 1
    print(f"SUBPHASE_TRACKER summary ({len(rows)} rows): {counts}")
    if args.status:
        for r in rows:
            print(f"  {r['id']:8s} | {r['status']:11s} | {r['skill']} | {r['task']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
