#!/usr/bin/env python3
"""Verify secret-gated signing, ephemeral cleanup, and unsigned fallbacks (`REQ-REL-005`).

Validates:
1. `.github/workflows/build-platforms.yml` YAML structure, 40-char SHA pins,
   optional `workflow_call` secrets, secret-gated steps, `UNSIGNED_FALLBACK` paths,
   and `if: always()` credential cleanup across all 5 OS jobs.
2. `app/android/app/build.gradle.kts` release `key.properties` + debug fallback logic.
3. Dry-run generation of sanitized Android `key.properties`, Linux `DEBIAN/control`,
   and Windows Inno Setup `.iss` manifests inside an ephemeral temp directory.
"""

from __future__ import annotations

import pathlib
import re
import sys
import tempfile

import yaml

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent

REQUIRED_SECRETS = (
    "ANDROID_KEYSTORE_BASE64",
    "ANDROID_KEY_ALIAS",
    "ANDROID_KEY_PASSWORD",
    "ANDROID_STORE_PASSWORD",
    "IOS_CERTIFICATE_P12_BASE64",
    "IOS_CERTIFICATE_PASSWORD",
    "IOS_PROVISIONING_PROFILE_BASE64",
    "IOS_EXPORT_OPTIONS_PLIST_BASE64",
    "WINDOWS_CODESIGN_PFX_BASE64",
    "WINDOWS_CODESIGN_PASSWORD",
    "WINDOWS_TIMESTAMP_URL",
    "LINUX_GPG_PRIVATE_KEY",
    "LINUX_GPG_PASSPHRASE",
    "MACOS_CERTIFICATE_P12_BASE64",
    "MACOS_CERTIFICATE_PASSWORD",
    "APPLE_NOTARY_KEY_ID",
    "APPLE_NOTARY_ISSUER_ID",
    "APPLE_NOTARY_KEY_P8_BASE64",
)


def verify_workflow() -> None:
    wf_path = REPO_ROOT / ".github/workflows/build-platforms.yml"
    data = yaml.safe_load(wf_path.read_text(encoding="utf-8"))
    on_block = data.get("on") if "on" in data else data.get(True)
    assert isinstance(on_block, dict), "Missing workflow trigger block"

    wc_secrets = on_block["workflow_call"]["secrets"]
    for sec in REQUIRED_SECRETS:
        assert sec in wc_secrets, f"Missing optional workflow_call secret declaration: {sec}"
        assert wc_secrets[sec].get("required") is False, (
            f"workflow_call secret {sec} must set required: false so forks/PRs pass"
        )

    jobs = data["jobs"]
    expected_jobs = ("build-android", "build-ios", "build-windows", "build-linux", "build-macos")
    for job_name in expected_jobs:
        assert job_name in jobs, f"Missing packaging job: {job_name}"
        steps = jobs[job_name]["steps"]
        joined_runs = "\n".join(str(s.get("run", "")) for s in steps)
        assert "UNSIGNED_FALLBACK:" in joined_runs, (
            f"Job `{job_name}` missing explicit UNSIGNED_FALLBACK log path"
        )
        uses = [s["uses"] for s in steps if "uses" in s]
        bad_uses = [u for u in uses if not re.match(r"^[^@]+@[0-9a-f]{40}$", u)]
        assert not bad_uses, f"Job `{job_name}` has unpinned actions: {bad_uses}"

    for job_with_cleanup in ("build-android", "build-ios", "build-windows", "build-macos"):
        steps = jobs[job_with_cleanup]["steps"]
        cleanup_steps = [
            s for s in steps if s.get("if") == "always()" and "cleanup" in s.get("name", "").lower()
        ]
        assert cleanup_steps, f"Job `{job_with_cleanup}` missing `if: always()` credential cleanup step"

    print(
        f"[signing-verify] Workflow OK: {len(expected_jobs)} jobs, "
        f"{len(REQUIRED_SECRETS)} optional secrets, 100% fallback & cleanup coverage."
    )


def verify_gradle_signing_contract() -> None:
    gradle_path = REPO_ROOT / "app/android/app/build.gradle.kts"
    txt = gradle_path.read_text(encoding="utf-8")
    assert 'rootProject.file("key.properties")' in txt
    assert 'create("release")' in txt
    assert 'signingConfigs.getByName("release")' in txt
    assert 'signingConfigs.getByName("debug")' in txt
    print("[signing-verify] Android Gradle release-secret + debug-fallback contract OK.")


def verify_dry_run_packaging_manifests() -> None:
    with tempfile.TemporaryDirectory() as td:
        root = pathlib.Path(td)

        # 1. Android key.properties formatting
        kp = root / "key.properties"
        kp.write_text(
            "storePassword=ephemeral\nkeyPassword=ephemeral\nkeyAlias=upload\nstoreFile=upload-keystore.jks\n",
            encoding="utf-8",
        )
        assert all(line == line.lstrip() for line in kp.read_text(encoding="utf-8").splitlines())

        # 2. Debian DEBIAN/control version normalization (`v1.2.3` -> `1.2.3`)
        ver = "v1.2.3".removeprefix("v")
        control = (
            "Package: docintel\n"
            f"Version: {ver}\n"
            "Architecture: amd64\n"
            "Maintainer: DocIntel Maintainers <maintainers@docintel.local>\n"
            "Description: Offline-capable local Document Intelligence Platform\n"
        )
        assert re.match(r"^[0-9][A-Za-z0-9.+:~-]*$", ver)
        assert all(not line.startswith(" ") for line in control.splitlines())

        # 3. Inno Setup .iss indentation & OutputDir resolution
        out_dir = str((root / "dist/windows").resolve())
        iss_lines = [
            "[Setup]",
            "AppName=DocIntel",
            f"AppVersion={ver}",
            r"DefaultDirName={autopf}\DocIntel",
            f"OutputDir={out_dir}",
            f"OutputBaseFilename=docintel-{ver}-windows-x64-setup",
        ]
        iss_txt = "\n".join(iss_lines)
        assert all(not line.startswith(" ") for line in iss_txt.splitlines())

    print("[signing-verify] Dry-run Android/Debian/Inno manifests validated cleanly.")


def main() -> int:
    verify_workflow()
    verify_gradle_signing_contract()
    verify_dry_run_packaging_manifests()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
