#!/usr/bin/env python3
"""Prepare standalone GitHub Release artifacts and verify `SHA256SUMS.txt` (`REQ-REL-006`).

Flattens separately downloaded platform artifacts (`dist/release/`), converts directory
bundles (unsigned `.xcarchive`) into single-platform `.xcarchive.tar.gz` archives while
strictly rejecting nested multi-platform ZIP bundles, generates deterministic `SHA256SUMS.txt`
and `RELEASE_NOTES.md`, and verifies checksums prior to release publication.
"""

from __future__ import annotations

import argparse
import hashlib
import pathlib
import re
import shutil
import sys
import tarfile

MULTI_PLATFORM_FORBIDDEN_NAMES = re.compile(r"(all[-_]?platforms|bundle[-_]?all)", re.IGNORECASE)

ALLOWED_RELEASE_SUFFIXES = (
    ".apk",
    ".aab",
    ".ipa",
    ".exe",
    ".deb",
    ".deb.asc",
    ".dmg",
    ".xcarchive.tar.gz",
    ".cdx.json",
    ".spdx.json",
    "THIRD_PARTY_NOTICES.md",
)


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def is_allowed_release_file(name: str) -> bool:
    return any(name.endswith(suffix) for suffix in ALLOWED_RELEASE_SUFFIXES)


def stage_release_assets(
    staging_dir: pathlib.Path,
    out_dir: pathlib.Path,
    version: str,
) -> list[pathlib.Path]:
    if not staging_dir.is_dir():
        raise FileNotFoundError(f"Staging directory not found: {staging_dir}")

    out_dir.mkdir(parents=True, exist_ok=True)
    clean_ver = version.removeprefix("v")
    staged: list[pathlib.Path] = []

    # Package directory bundles (`.xcarchive`) singly without nesting multiple platforms.
    xcarchives = sorted(p for p in staging_dir.rglob("*.xcarchive") if p.is_dir())
    for xc in xcarchives:
        tar_name = f"docintel-{clean_ver}-ios-arm64.xcarchive.tar.gz"
        tar_path = out_dir / tar_name
        with tarfile.open(tar_path, "w:gz") as tf:
            tf.add(xc, arcname=xc.name)
        staged.append(tar_path)

    for src in sorted(p for p in staging_dir.rglob("*") if p.is_file()):
        # Skip files nested inside an `.xcarchive` directory bundle already handled above.
        if any(parent.name.endswith(".xcarchive") for parent in src.parents):
            continue
        if MULTI_PLATFORM_FORBIDDEN_NAMES.search(src.name):
            raise ValueError(f"Forbidden multi-platform archive detected: {src.name}")
        if not is_allowed_release_file(src.name):
            continue
        dst = out_dir / src.name
        if dst.exists():
            raise ValueError(f"Duplicate standalone artifact filename detected: {src.name}")
        shutil.copy2(src, dst)
        staged.append(dst)

    if not staged:
        raise RuntimeError(f"No standalone release artifacts found under {staging_dir}")

    staged_sorted = sorted(staged, key=lambda p: p.name)
    checksum_lines = [f"{sha256_file(p)}  {p.name}" for p in staged_sorted]
    sums_path = out_dir / "SHA256SUMS.txt"
    sums_path.write_text("\n".join(checksum_lines) + "\n", encoding="utf-8", newline="\n")

    notes = [
        f"# DocIntel `v{clean_ver}` Release",
        "",
        "Offline-first, zero-egress Cross-Platform Document Intelligence Platform.",
        "",
        "## Standalone Per-Platform Assets",
        "",
        "| File | SHA-256 | Size (Bytes) |",
        "|---|---|---:|",
    ]
    for p in staged_sorted:
        notes.append(f"| `{p.name}` | `{sha256_file(p)}` | {p.stat().st_size} |")
    notes.extend(
        [
            "",
            "Verify downloads locally:",
            "```bash",
            "sha256sum -c SHA256SUMS.txt",
            "```",
            "",
        ]
    )
    (out_dir / "RELEASE_NOTES.md").write_text("\n".join(notes), encoding="utf-8", newline="\n")

    print(
        f"[release] Staged {len(staged_sorted)} standalone assets + SHA256SUMS.txt -> {out_dir}"
    )
    return staged_sorted


def verify_checksums_dir(release_dir: pathlib.Path) -> int:
    sums_path = release_dir / "SHA256SUMS.txt"
    if not sums_path.is_file():
        print(f"[release] FAIL: Missing {sums_path}", file=sys.stderr)
        return 1

    entries = [
        line.strip() for line in sums_path.read_text(encoding="utf-8").splitlines() if line.strip()
    ]
    if not entries:
        print("[release] FAIL: SHA256SUMS.txt is empty.", file=sys.stderr)
        return 1

    for line in entries:
        parts = line.split()
        if len(parts) != 2:
            print(f"[release] FAIL: Malformed checksum line: {line}", file=sys.stderr)
            return 1
        expected_hash, rel_name = parts
        if MULTI_PLATFORM_FORBIDDEN_NAMES.search(rel_name):
            print(f"[release] FAIL: Multi-platform bundle forbidden: {rel_name}", file=sys.stderr)
            return 1
        target = release_dir / rel_name
        if not target.is_file():
            print(f"[release] FAIL: Missing artifact listed in SHA256SUMS.txt: {rel_name}", file=sys.stderr)
            return 1
        actual = sha256_file(target)
        if actual != expected_hash:
            print(
                f"[release] FAIL: SHA-256 mismatch for {rel_name}: expected {expected_hash}, got {actual}",
                file=sys.stderr,
            )
            return 1

    print(f"[release] OK: Verified {len(entries)} SHA-256 entries in {sums_path}.")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Stage GitHub Release artifacts and verify SHA256SUMS.")
    parser.add_argument("--staging-dir", type=pathlib.Path)
    parser.add_argument("--out-dir", type=pathlib.Path)
    parser.add_argument("--version", default="2.2.5")
    parser.add_argument("--verify-dir", type=pathlib.Path)
    args = parser.parse_args()

    if args.staging_dir and args.out_dir:
        stage_release_assets(args.staging_dir, args.out_dir, args.version)
    if args.verify_dir:
        return verify_checksums_dir(args.verify_dir)
    if not (args.staging_dir and args.out_dir) and not args.verify_dir:
        parser.error("Provide --staging-dir + --out-dir and/or --verify-dir")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
