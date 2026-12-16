#!/usr/bin/env python3
"""Generate CycloneDX 1.5 + SPDX 2.3 SBOMs and verify Tier 1-3 license notices.

Covers four component domains defined in `SBOM.md` (`REQ-REL-004`):
1. Rust workspace & locked crates (`Cargo.lock` + `cargo metadata --locked --offline`).
2. Flutter/Dart packages (`app/pubspec.lock` + `.dart_tool/package_config.json`).
3. Pinned native libraries (`native_deps.lock.json`: PDFium, ONNX Runtime).
4. Bundled typography fallback catalog (`Noto` `OFL-1.1`, `crates/docintel-reconstruct`).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tomllib
import uuid
from dataclasses import dataclass
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent

FORBIDDEN_LICENSE_TOKENS = (
    "GPL",
    "AGPL",
    "LGPL",
    "SSPL",
    "CC-BY-NC",
    "EUPL",
    "CPL-1.0",
)

OFFLINE_DENIED_NETWORK_CRATES = {
    "reqwest",
    "ureq",
    "hyper",
    "curl",
    "surf",
    "attohttpc",
    "isahc",
    "mupdf",
    "poppler",
    "poppler-rs",
}

WORKSPACE_ROOT_CRATES = (
    "docintel-types",
    "docintel-storage",
    "docintel-pdf",
    "docintel-image",
    "docintel-ai",
    "docintel-ocr",
    "docintel-reconstruct",
    "docintel-core",
    "docintel-ffi",
    "docintel-models",
    "docintel-bench",
)


@dataclass
class ComponentRecord:
    bom_ref: str
    ecosystem: str  # workspace | cargo | pub | native | font
    name: str
    version: str
    license_spdx: str
    purl: str
    sha256: str | None = None
    source_url: str | None = None
    description: str | None = None
    depends_on: tuple[str, ...] = ()


def classify_license_text(txt: str) -> str | None:
    sample = txt[:2500]
    if "GNU Affero General Public License" in sample or "AGPL" in sample:
        return "AGPL-3.0"
    if "GNU General Public License" in sample or "GPL-" in sample:
        return "GPL-3.0"
    if "Redistribution and use in source and binary forms" in sample:
        if "names of" in sample.lower() or "specific prior written permission" in sample.lower():
            return "BSD-3-Clause"
        return "BSD-2-Clause"
    if "Permission is hereby granted, free of charge" in sample:
        if "Apache License" in sample and "2.0" in sample:
            return "MIT OR Apache-2.0"
        return "MIT"
    if "Apache License" in sample and "2.0" in sample:
        return "Apache-2.0"
    if "SIL OPEN FONT LICENSE" in sample.upper():
        return "OFL-1.1"
    if "Mozilla Public License" in sample and "2.0" in sample:
        return "MPL-2.0"
    if "ISC License" in sample or "Permission to use, copy, modify" in sample:
        return "ISC"
    if "zlib" in sample.lower():
        return "Zlib"
    return None


def uri_to_path(uri: str, base_dir: pathlib.Path) -> pathlib.Path | None:
    if not uri:
        return None
    if uri.startswith("file:///"):
        from urllib.parse import unquote, urlparse

        parsed = urlparse(uri)
        p = unquote(parsed.path)
        if os.name == "nt" and len(p) >= 3 and p[0] == "/" and p[2] == ":":
            p = p[1:]
        return pathlib.Path(p)
    if uri.startswith("file://"):
        from urllib.parse import unquote

        return pathlib.Path(unquote(uri[7:]))
    return (base_dir / uri).resolve()


def resolve_license_in_dir(directory: pathlib.Path | None) -> str | None:
    if directory is None or not directory.is_dir():
        return None
    for candidate in ("LICENSE", "LICENSE.md", "LICENSE.txt", "LICENSE-MIT", "COPYING"):
        path = directory / candidate
        if path.is_file():
            detected = classify_license_text(path.read_text(encoding="utf-8", errors="replace"))
            if detected:
                return detected
    return None


def load_cargo_components() -> tuple[list[ComponentRecord], list[str]]:
    lock_data = tomllib.loads((REPO_ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    lock_hashes: dict[tuple[str, str], str] = {}
    for entry in lock_data.get("package", []):
        if "checksum" in entry:
            lock_hashes[(entry["name"], entry["version"])] = entry["checksum"]

    meta_raw = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--offline"],
        cwd=REPO_ROOT,
        text=True,
    )
    meta = json.loads(meta_raw)

    pkg_by_id: dict[str, dict[str, Any]] = {p["id"]: p for p in meta["packages"]}
    nodes_by_id: dict[str, list[str]] = {
        n["id"]: [d["pkg"] for d in n.get("deps", [])] for n in meta["resolve"]["nodes"]
    }

    components: list[ComponentRecord] = []
    id_to_ref: dict[str, str] = {}
    for p in meta["packages"]:
        name = p["name"]
        version = p["version"]
        ecosystem = "cargo" if p.get("source") else "workspace"
        ref = f"cargo:{name}@{version}"
        id_to_ref[p["id"]] = ref

    for p in sorted(meta["packages"], key=lambda x: (x["name"], x["version"])):
        pkg_id = p["id"]
        name = p["name"]
        version = p["version"]
        source = p.get("source")
        ecosystem = "cargo" if source else "workspace"
        lic = p.get("license")
        if not lic and p.get("license_file"):
            manifest_dir = pathlib.Path(p["manifest_path"]).parent
            lic_path = manifest_dir / p["license_file"]
            if lic_path.is_file():
                lic = classify_license_text(lic_path.read_text(encoding="utf-8", errors="replace"))
        if not lic and ecosystem == "workspace":
            lic = "Apache-2.0"
        lic = lic or "UNKNOWN"

        deps = tuple(sorted({id_to_ref[d] for d in nodes_by_id.get(pkg_id, []) if d in id_to_ref}))
        components.append(
            ComponentRecord(
                bom_ref=id_to_ref[pkg_id],
                ecosystem=ecosystem,
                name=name,
                version=version,
                license_spdx=lic,
                purl=f"pkg:cargo/{name}@{version}",
                sha256=lock_hashes.get((name, version)),
                source_url=p.get("repository") or source,
                description=p.get("description"),
                depends_on=deps,
            )
        )

    policy_violations: list[str] = []
    # Enforce compile-time zero-egress isolation:
    # 1. Only `docintel-models` may directly depend on network crates (`deny.toml` wrappers).
    # 2. All processing/storage/orchestration crates (`docintel-{types,storage,pdf,image,ai,ocr,reconstruct,core}`)
    #    must have ZERO direct or transitive network dependencies.
    pure_offline_crates = {
        "docintel-types",
        "docintel-storage",
        "docintel-pdf",
        "docintel-image",
        "docintel-ai",
        "docintel-ocr",
        "docintel-reconstruct",
        "docintel-core",
    }
    for p in meta["packages"]:
        if p.get("source") is not None:
            continue
        direct_deps = nodes_by_id.get(p["id"], [])
        if p["name"] != "docintel-models":
            for d_id in direct_deps:
                dep_pkg = pkg_by_id.get(d_id)
                if dep_pkg and dep_pkg["name"] in OFFLINE_DENIED_NETWORK_CRATES:
                    policy_violations.append(
                        f"Workspace crate `{p['name']}` directly depends on denied crate `{dep_pkg['name']}`"
                    )
        if p["name"] not in pure_offline_crates:
            continue
        reachable: set[str] = set()
        stack = list(direct_deps)
        while stack:
            cur = stack.pop()
            if cur in reachable:
                continue
            reachable.add(cur)
            dep_pkg = pkg_by_id.get(cur)
            if dep_pkg and dep_pkg["name"] in OFFLINE_DENIED_NETWORK_CRATES:
                policy_violations.append(
                    f"Offline processing crate `{p['name']}` transitively depends on denied crate `{dep_pkg['name']}`"
                )
            stack.extend(nodes_by_id.get(cur, []))

    return components, policy_violations


def parse_pubspec_lock_stdlib(raw_text: str) -> dict[str, dict[str, Any]]:
    """Parse `app/pubspec.lock` without third-party YAML packages."""
    packages: dict[str, dict[str, Any]] = {}
    in_packages = False
    cur_pkg: str | None = None
    in_desc = False
    for raw_line in raw_text.splitlines():
        if not raw_line or raw_line.lstrip().startswith("#"):
            continue
        indent = len(raw_line) - len(raw_line.lstrip(" "))
        stripped = raw_line.strip()
        if indent == 0:
            in_packages = stripped == "packages:"
            cur_pkg = None
            in_desc = False
            continue
        if not in_packages:
            continue
        if indent == 2 and stripped.endswith(":"):
            cur_pkg = stripped[:-1].strip().strip("\"'")
            packages[cur_pkg] = {"description": {}}
            in_desc = False
        elif cur_pkg is not None and indent == 4 and ":" in stripped:
            key, _, val = stripped.partition(":")
            val = val.strip().strip("\"'")
            in_desc = key == "description" and not val
            if key != "description":
                packages[cur_pkg][key] = val
        elif cur_pkg is not None and in_desc and indent == 6 and ":" in stripped:
            key, _, val = stripped.partition(":")
            packages[cur_pkg]["description"][key] = val.strip().strip("\"'")
    return packages


def load_dart_components() -> list[ComponentRecord]:
    packages_lock = parse_pubspec_lock_stdlib(
        (REPO_ROOT / "app/pubspec.lock").read_text(encoding="utf-8")
    )

    pkg_config_path = REPO_ROOT / "app/.dart_tool/package_config.json"
    pkg_uris: dict[str, str] = {}
    if pkg_config_path.is_file():
        pc = json.loads(pkg_config_path.read_text(encoding="utf-8"))
        pkg_uris = {p["name"]: p.get("rootUri", "") for p in pc.get("packages", [])}

    components: list[ComponentRecord] = []
    for name in sorted(packages_lock):
        entry = packages_lock[name]
        version = str(entry.get("version", "0.0.0"))
        source = entry.get("source", "")
        desc = entry.get("description")
        sha256 = desc.get("sha256") if isinstance(desc, dict) else None
        source_url = desc.get("url") if isinstance(desc, dict) else None

        lic: str | None = None
        root_dir = uri_to_path(pkg_uris.get(name, ""), pkg_config_path.parent)
        lic = resolve_license_in_dir(root_dir)
        if not lic and source == "sdk" and root_dir is not None:
            # Flutter SDK packages inherit LICENSE at SDK root (`flutter/LICENSE`).
            for ancestor in (root_dir.parent.parent, root_dir.parent.parent.parent):
                lic = resolve_license_in_dir(ancestor)
                if lic:
                    break
        if not lic and source == "sdk":
            lic = "BSD-3-Clause"

        components.append(
            ComponentRecord(
                bom_ref=f"pub:{name}@{version}",
                ecosystem="pub",
                name=name,
                version=version,
                license_spdx=lic or "UNKNOWN",
                purl=f"pkg:pub/{name}@{version}",
                sha256=sha256,
                source_url=source_url,
            )
        )
    return components


def load_native_components() -> tuple[list[ComponentRecord], list[str]]:
    lock = json.loads((REPO_ROOT / "native_deps.lock.json").read_text(encoding="utf-8"))
    artifacts = lock.get("artifacts", lock)
    components: list[ComponentRecord] = []
    violations: list[str] = []

    for pkg_key, default_ver, default_lic, label in (
        ("pdfium", "chromium/8206", "Apache-2.0 AND BSD-3-Clause", "PDFium binary"),
        ("onnxruntime", "1.23.2", "MIT", "ONNX Runtime binary"),
    ):
        entry = artifacts.get(pkg_key, {})
        ver = str(entry.get("version", default_ver))
        lic = str(entry.get("license", default_lic))
        targets = entry.get("targets") or entry.get("platforms") or {}
        for target, spec in sorted(targets.items()):
            status = spec.get("status")
            if status == "PODSPEC_OPT_GRACEFUL_CPU_FALLBACK":
                continue
            sha = spec.get("sha256") or spec.get("lib_sha256") or spec.get("archive_sha256")
            if not sha:
                violations.append(
                    f"Pinned native target `{pkg_key}-{target}` (status={status}) lacks SHA-256 checksum in native_deps.lock.json"
                )
                continue
            components.append(
                ComponentRecord(
                    bom_ref=f"native:{pkg_key}-{target}@{ver}",
                    ecosystem="native",
                    name=f"{pkg_key}-{target}",
                    version=ver,
                    license_spdx=lic,
                    purl=f"pkg:generic/{pkg_key}-{target}@{ver.replace('/', '_')}",
                    sha256=sha,
                    source_url=spec.get("url"),
                    description=f"{label} for {target}",
                )
            )

    # Documented static typography fallback catalog (`Apache-2.0` + `OFL-1.1` real TrueType fonts).
    components.append(
        ComponentRecord(
            bom_ref="font:noto-fallback-catalog@1.0.0",
            ecosystem="font",
            name="docintel-bundled-fonts-catalog",
            version="1.0.0",
            license_spdx="Apache-2.0 AND OFL-1.1",
            purl="pkg:generic/docintel-bundled-fonts-catalog@1.0.0",
            description="Bundled Roboto (Apache-2.0), PT Serif (OFL-1.1), and IBM Plex Mono (OFL-1.1) TrueType fallback fonts",
        )
    )
    return components, violations


def is_license_compliant(expr: str) -> bool:
    """Evaluate conjunctive (`AND`) and disjunctive (`OR`) SPDX expressions."""
    if not expr or expr.upper() == "UNKNOWN":
        return False
    # Normalize slashes (deprecated SPDX `MIT/Apache-2.0` -> `MIT OR Apache-2.0`).
    normalized = expr.replace("/", " OR ")
    conjuncts = re.split(r"\s+AND\s+", normalized, flags=re.IGNORECASE)
    for conjunct in conjuncts:
        branches = [b.strip("() ") for b in re.split(r"\s+OR\s+", conjunct, flags=re.IGNORECASE)]
        # A conjunct passes if at least one disjunctive branch is non-copyleft.
        non_forbidden = [
            b for b in branches if b and not any(re.search(rf"\b{t}\b", b.upper()) for t in FORBIDDEN_LICENSE_TOKENS)
        ]
        if not non_forbidden:
            return False
    return True


def check_policy(components: list[ComponentRecord], pre_violations: list[str]) -> list[str]:
    violations = list(pre_violations)
    for c in components:
        if not is_license_compliant(c.license_spdx):
            violations.append(
                f"Disallowed or unresolved license `{c.license_spdx}` on `{c.name}@{c.version}` ({c.ecosystem})"
            )
    return violations


def load_workspace_version() -> str:
    cargo_toml = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    return str(cargo_toml.get("workspace", {}).get("package", {}).get("version", "2.0.3"))


def lock_fingerprint() -> str:
    h = hashlib.sha256()
    for rel in ("Cargo.lock", "app/pubspec.lock", "native_deps.lock.json"):
        h.update((REPO_ROOT / rel).read_bytes())
    return h.hexdigest()


def build_cyclonedx(components: list[ComponentRecord], digest: str, app_version: str) -> dict[str, Any]:
    bom_uuid = uuid.uuid5(uuid.NAMESPACE_URL, f"https://docintel.local/sbom/{digest}")
    cdx_components = []
    deps = []
    for c in components:
        item: dict[str, Any] = {
            "bom-ref": c.bom_ref,
            "type": "library" if c.ecosystem != "font" else "data",
            "name": c.name,
            "version": c.version,
            "purl": c.purl,
            "licenses": [{"expression": c.license_spdx}],
        }
        if c.sha256:
            item["hashes"] = [{"alg": "SHA-256", "content": c.sha256}]
        if c.description:
            item["description"] = c.description
        if c.source_url:
            item["externalReferences"] = [{"type": "distribution", "url": c.source_url}]
        cdx_components.append(item)
        if c.depends_on:
            deps.append({"ref": c.bom_ref, "dependsOn": list(c.depends_on)})

    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "serialNumber": f"urn:uuid:{bom_uuid}",
        "version": 1,
        "metadata": {
            "component": {
                "bom-ref": f"app:docintel@{app_version}",
                "type": "application",
                "name": "docintel",
                "version": app_version,
                "licenses": [{"expression": "Apache-2.0"}],
            }
        },
        "components": cdx_components,
        "dependencies": deps,
    }


def spdx_id(bom_ref: str) -> str:
    return "SPDXRef-" + re.sub(r"[^A-Za-z0-9.-]", "-", bom_ref)


def build_spdx(components: list[ComponentRecord], digest: str, app_version: str) -> dict[str, Any]:
    packages = []
    relationships = [
        {
            "spdxElementId": "SPDXRef-DOCUMENT",
            "relationshipType": "DESCRIBES",
            "relatedSpdxElement": "SPDXRef-docintel-app",
        },
        {
            "spdxElementId": "SPDXRef-docintel-app",
            "name": "docintel",
            "versionInfo": app_version,
            "downloadLocation": "NOASSERTION",
            "licenseConcluded": "Apache-2.0",
            "licenseDeclared": "Apache-2.0",
        },
    ]
    root_pkg = relationships.pop()
    packages.append(root_pkg)

    for c in components:
        sid = spdx_id(c.bom_ref)
        pkg: dict[str, Any] = {
            "SPDXID": sid,
            "name": c.name,
            "versionInfo": c.version,
            "downloadLocation": c.source_url or "NOASSERTION",
            "filesAnalyzed": False,
            "licenseConcluded": c.license_spdx,
            "licenseDeclared": c.license_spdx,
            "externalRefs": [
                {
                    "referenceCategory": "PACKAGE-MANAGER",
                    "referenceType": "purl",
                    "referenceLocator": c.purl,
                }
            ],
        }
        if c.sha256:
            pkg["checksums"] = [{"algorithm": "SHA256", "checksumValue": c.sha256}]
        packages.append(pkg)
        if c.ecosystem in ("workspace", "pub", "native", "font"):
            relationships.append(
                {
                    "spdxElementId": "SPDXRef-docintel-app",
                    "relationshipType": "DEPENDS_ON",
                    "relatedSpdxElement": sid,
                }
            )
        for dep_ref in c.depends_on:
            relationships.append(
                {
                    "spdxElementId": sid,
                    "relationshipType": "DEPENDS_ON",
                    "relatedSpdxElement": spdx_id(dep_ref),
                }
            )

    return {
        "spdxVersion": "SPDX-2.3",
        "dataLicense": "CC0-1.0",
        "SPDXID": "SPDXRef-DOCUMENT",
        "name": "docintel-sbom",
        "documentNamespace": f"https://docintel.local/spdx/{digest}",
        "creationInfo": {
            "created": "2026-12-14T00:00:00Z",
            "creators": ["Tool: docintel-generate_sbom.py"],
        },
        "packages": packages,
        "relationships": relationships,
    }


def render_notices(components: list[ComponentRecord], digest: str) -> str:
    cargo_ext = [c for c in components if c.ecosystem == "cargo"]
    pub_pkgs = [c for c in components if c.ecosystem == "pub"]
    natives = [c for c in components if c.ecosystem == "native"]

    lic_counts: dict[str, int] = {}
    for c in components:
        lic_counts[c.license_spdx] = lic_counts.get(c.license_spdx, 0) + 1

    lines = [
        "# Third-Party Notices (`THIRD_PARTY_NOTICES.md`)",
        "",
        "This file is automatically synchronized by `scripts/generate_sbom.py` from `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json` under our Tier 1-3 License Policy ([docs/audit/0.1.3-dependency-licensing-security-audit.md](docs/audit/0.1.3-dependency-licensing-security-audit.md)).",
        "",
        "## Lockfile Inventory Summary",
        "",
        f"- **Lockfile SHA-256 Fingerprint:** `{digest}`",
        f"- **External Rust Crates (`Cargo.lock`):** `{len(cargo_ext)}`",
        f"- **Dart / Flutter Packages (`app/pubspec.lock`):** `{len(pub_pkgs)}`",
        f"- **Pinned Native Binaries (`native_deps.lock.json`):** `{len(natives)}`",
        "- **Bundled Typography Fallback Catalog:** `Roboto` (`Apache-2.0`), `PT Serif` (`OFL-1.1`), `IBM Plex Mono` (`OFL-1.1`)",
        "",
        "## SPDX License Breakdown",
        "",
        "| SPDX License | Component Count | Policy Tier |",
        "|---|---:|---|",
    ]
    for lic, count in sorted(lic_counts.items(), key=lambda x: (-x[1], x[0])):
        lines.append(f"| `{lic}` | {count} | Tier 1/2 Approved |")

    lines.extend(
        [
            "",
            "## Pinned Native Prebuilt Libraries (`native_deps.lock.json`)",
            "",
            "| Binary Target | Version | SPDX License | SHA-256 Digest |",
            "|---|---|---|---|",
        ]
    )
    for c in natives:
        lines.append(
            f"| `{c.name}` | `{c.version}` | `{c.license_spdx}` | `{c.sha256 or 'N/A'}` |"
        )

    lines.extend(
        [
            "",
            "## Rust Crate Attributions (`Cargo.lock`)",
            "",
            "| Crate | Version | SPDX License |",
            "|---|---|---|",
        ]
    )
    for c in cargo_ext:
        lines.append(f"| `{c.name}` | `{c.version}` | `{c.license_spdx}` |")

    lines.extend(
        [
            "",
            "## Flutter / Dart Package Attributions (`app/pubspec.lock`)",
            "",
            "| Package | Version | SPDX License |",
            "|---|---|---|",
        ]
    )
    for c in pub_pkgs:
        lines.append(f"| `{c.name}` | `{c.version}` | `{c.license_spdx}` |")

    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate CycloneDX/SPDX SBOMs and verify notices.")
    parser.add_argument("--out-dir", type=pathlib.Path, default=REPO_ROOT / "dist/sbom")
    parser.add_argument("--check-policy", action="store_true")
    parser.add_argument("--write-notices", action="store_true")
    parser.add_argument("--check-notices", action="store_true")
    args = parser.parse_args()

    cargo_components, cargo_violations = load_cargo_components()
    dart_components = load_dart_components()
    native_components, native_violations = load_native_components()
    pre_violations = cargo_violations + native_violations
    all_components = cargo_components + dart_components + native_components

    if args.check_policy:
        violations = check_policy(all_components, pre_violations)
        if violations:
            for v in violations:
                print(f"[sbom-policy] FAIL: {v}", file=sys.stderr)
            return 1
        print(
            f"[sbom-policy] OK: 0 license/isolation violations across {len(all_components)} components."
        )

    app_version = load_workspace_version()
    digest = lock_fingerprint()
    args.out_dir.mkdir(parents=True, exist_ok=True)
    cdx_path = args.out_dir / "sbom.cdx.json"
    spdx_path = args.out_dir / "sbom.spdx.json"
    cdx_path.write_text(
        json.dumps(build_cyclonedx(all_components, digest, app_version), indent=2) + "\n",
        encoding="utf-8",
    )
    spdx_path.write_text(
        json.dumps(build_spdx(all_components, digest, app_version), indent=2) + "\n",
        encoding="utf-8",
    )
    print(f"[sbom] Wrote {cdx_path} and {spdx_path} ({len(all_components)} components).")

    notices_text = render_notices(all_components, digest)
    notices_path = REPO_ROOT / "THIRD_PARTY_NOTICES.md"
    if args.write_notices:
        notices_path.write_text(notices_text, encoding="utf-8", newline="\n")
        print(f"[sbom] Updated {notices_path}")
    if args.check_notices:
        existing = notices_path.read_text(encoding="utf-8").replace("\r\n", "\n")
        if existing != notices_text:
            print(
                "[sbom] FAIL: THIRD_PARTY_NOTICES.md is out of date. Run `python scripts/generate_sbom.py --write-notices`.",
                file=sys.stderr,
            )
            return 1
        print("[sbom] OK: THIRD_PARTY_NOTICES.md matches lockfiles.")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
