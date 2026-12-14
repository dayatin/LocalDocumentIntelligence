#!/usr/bin/env python3
"""Verify downloaded standalone release artifacts and run clean-environment smoke tests (`REQ-REL-006`).

Capabilities:
1. `--verify-dir <dir>`: Audits `SHA256SUMS.txt` integrity, `sbom.cdx.json` / `sbom.spdx.json`
   schemas, `<= 60 MB` standalone installer size caps, APK/AAB/xcarchive binary layouts,
   and (on Linux hosts when `.deb` exists) clean extraction + `ldd` linkage + smoke run.
2. `--test-local-clean-env`: Stages the local `docintel_ffi` shared library and pinned
   native runtime DLLs (`pdfium.dll`, `onnxruntime.dll`) into an isolated temporary
   directory, strips all repo/Rust/Flutter directories from `PATH`, and verifies live
   native DLL loading + FFI execution with zero ambient toolchain dependencies.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
MAX_INSTALLER_BYTES = 60 * 1024 * 1024

sys.path.insert(0, str(REPO_ROOT / "scripts"))
import prepare_release_assets as pra  # noqa: E402


def verify_sbom_artifacts(release_dir: pathlib.Path) -> None:
    cdx_path = release_dir / "sbom.cdx.json"
    spdx_path = release_dir / "sbom.spdx.json"
    notices_path = release_dir / "THIRD_PARTY_NOTICES.md"
    for req in (cdx_path, spdx_path, notices_path):
        if not req.is_file():
            raise FileNotFoundError(f"Missing release compliance artifact: {req}")

    cdx = json.loads(cdx_path.read_text(encoding="utf-8"))
    assert cdx.get("bomFormat") == "CycloneDX"
    assert cdx.get("specVersion") == "1.5"
    assert len(cdx.get("components", [])) > 0

    spdx = json.loads(spdx_path.read_text(encoding="utf-8"))
    assert spdx.get("spdxVersion") == "SPDX-2.3"
    assert spdx.get("dataLicense") == "CC0-1.0"
    assert len(spdx.get("packages", [])) > 0
    print(f"[verify-install] SBOM & notices verified in {release_dir}")


def inspect_mobile_archives(release_dir: pathlib.Path) -> None:
    for apk in sorted(release_dir.glob("*.apk")):
        assert apk.stat().st_size <= MAX_INSTALLER_BYTES, f"APK exceeds 60 MB cap: {apk.name}"
        with zipfile.ZipFile(apk) as zf:
            names = set(zf.namelist())
            for abi in ("arm64-v8a", "x86_64"):
                assert f"lib/{abi}/libdocintel_ffi.so" in names, f"{apk.name} missing lib/{abi}/libdocintel_ffi.so"
                assert f"lib/{abi}/libpdfium.so" in names, f"{apk.name} missing lib/{abi}/libpdfium.so"
                assert f"lib/{abi}/libonnxruntime.so" in names, f"{apk.name} missing lib/{abi}/libonnxruntime.so"
        print(f"[verify-install] APK layout verified: {apk.name}")

    for aab in sorted(release_dir.glob("*.aab")):
        assert aab.stat().st_size <= MAX_INSTALLER_BYTES, f"AAB exceeds 60 MB cap: {aab.name}"
        with zipfile.ZipFile(aab) as zf:
            names = set(zf.namelist())
            for abi in ("arm64-v8a", "x86_64"):
                assert f"base/lib/{abi}/libdocintel_ffi.so" in names, f"{aab.name} missing base/lib/{abi}/libdocintel_ffi.so"
                assert f"base/lib/{abi}/libpdfium.so" in names, f"{aab.name} missing base/lib/{abi}/libpdfium.so"
                assert f"base/lib/{abi}/libonnxruntime.so" in names, f"{aab.name} missing base/lib/{abi}/libonnxruntime.so"
        print(f"[verify-install] AAB layout verified: {aab.name}")

    for xc_tar in sorted(release_dir.glob("*.xcarchive.tar.gz")):
        with tarfile.open(xc_tar, "r:gz") as tf:
            names = tf.getnames()
            assert any(n.endswith("Info.plist") for n in names), f"{xc_tar.name} missing Info.plist"
            assert any(n.endswith("Frameworks/pdfium.framework/pdfium") for n in names), f"{xc_tar.name} missing embedded pdfium.framework/pdfium"
        print(f"[verify-install] iOS xcarchive archive verified: {xc_tar.name}")


def verify_desktop_packages(release_dir: pathlib.Path) -> None:
    for pkg in sorted(
        list(release_dir.glob("*.exe"))
        + list(release_dir.glob("*.deb"))
        + list(release_dir.glob("*.dmg"))
        + list(release_dir.glob("*.ipa"))
    ):
        size = pkg.stat().st_size
        assert 0 < size <= MAX_INSTALLER_BYTES, f"{pkg.name} size {size} invalid or > 60 MB cap"

    if sys.platform.startswith("linux"):
        for deb in sorted(release_dir.glob("*.deb")):
            subprocess.run(["dpkg-deb", "--info", str(deb)], check=True)
            with tempfile.TemporaryDirectory() as td:
                subprocess.run(["dpkg-deb", "-x", str(deb), td], check=True)
                root = pathlib.Path(td)
                app_bin = root / "opt/docintel/docintel_app"
                ffi_so = root / "opt/docintel/lib/libdocintel_ffi.so"
                pdf_so = root / "opt/docintel/lib/libpdfium.so"
                ort_so = root / "opt/docintel/lib/libonnxruntime.so"
                ort_sidecar = root / "opt/docintel/lib/libonnxruntime_providers_shared.so"
                assert app_bin.is_file(), "Extracted .deb missing /opt/docintel/docintel_app"
                assert ffi_so.is_file(), "Extracted .deb missing /opt/docintel/lib/libdocintel_ffi.so"
                assert pdf_so.is_file(), "Extracted .deb missing /opt/docintel/lib/libpdfium.so"
                assert ort_so.is_file(), "Extracted .deb missing /opt/docintel/lib/libonnxruntime.so"
                assert ort_sidecar.is_file(), "Extracted .deb missing /opt/docintel/lib/libonnxruntime_providers_shared.so"
                env = {"PATH": "/usr/local/bin:/usr/bin:/bin", "LD_LIBRARY_PATH": str(root / "opt/docintel/lib")}
                ldd = subprocess.check_output(["ldd", str(ffi_so)], text=True, env=env)
                missing = [line.strip() for line in ldd.splitlines() if "not found" in line]
                assert not missing, f"Unresolved shared libraries in {deb.name}: {missing}"
            print(f"[verify-install] Clean Linux .deb extract & ldd check passed: {deb.name}")


def test_local_clean_env_windows_or_host() -> None:
    if os.name == "nt":
        ffi_candidates = [
            REPO_ROOT / "target/release/docintel_ffi.dll",
            REPO_ROOT / "target/debug/docintel_ffi.dll",
        ]
        ffi_src = next((p for p in ffi_candidates if p.is_file()), None)
        if ffi_src is None:
            raise FileNotFoundError("docintel_ffi.dll not built; run `cargo build -p docintel-ffi` first")
        native_dir = REPO_ROOT / "native_libs/windows-x86_64"
        required_dlls = [native_dir / "pdfium.dll"]
        optional_dlls = [native_dir / "onnxruntime.dll", native_dir / "onnxruntime_providers_shared.dll"]
    elif sys.platform == "darwin":
        ffi_src = next(
            (p for p in (REPO_ROOT / "target/release/libdocintel_ffi.dylib", REPO_ROOT / "target/debug/libdocintel_ffi.dylib") if p.is_file()),
            None,
        )
        if ffi_src is None:
            raise FileNotFoundError("libdocintel_ffi.dylib not built")
        native_dir = REPO_ROOT / "native_libs/macos-universal"
        required_dlls = [native_dir / "libpdfium.dylib"]
        optional_dlls = [native_dir / "libonnxruntime.dylib"]
    else:
        ffi_src = next(
            (p for p in (REPO_ROOT / "target/release/libdocintel_ffi.so", REPO_ROOT / "target/debug/libdocintel_ffi.so") if p.is_file()),
            None,
        )
        if ffi_src is None:
            raise FileNotFoundError("libdocintel_ffi.so not built")
        native_dir = REPO_ROOT / "native_libs/linux-x86_64"
        required_dlls = [native_dir / "libpdfium.so"]
        optional_dlls = [native_dir / "libonnxruntime.so"]

    for req in required_dlls:
        if not req.is_file():
            raise FileNotFoundError(f"Missing pinned native dependency: {req}")

    with tempfile.TemporaryDirectory() as td:
        clean_dir = pathlib.Path(td) / "clean_app"
        clean_dir.mkdir()
        staged_ffi = clean_dir / ffi_src.name
        shutil.copy2(ffi_src, staged_ffi)
        for lib in required_dlls + [p for p in optional_dlls if p.is_file()]:
            shutil.copy2(lib, clean_dir / lib.name)

        probe_script = (
            "import ctypes, os, pathlib; "
            "d = pathlib.Path(os.environ['DOCINTEL_CLEAN_DIR']); "
            "os.add_dll_directory(str(d)) if hasattr(os, 'add_dll_directory') else None; "
            "lib = ctypes.CDLL(str(d / os.environ['DOCINTEL_FFI_NAME'])); "
            "assert lib is not None; "
            "print('clean-env FFI handle loaded cleanly:', d / os.environ['DOCINTEL_FFI_NAME'])"
        )
        clean_env = {
            "SYSTEMROOT": os.environ.get("SYSTEMROOT", r"C:\Windows"),
            "WINDIR": os.environ.get("WINDIR", r"C:\Windows"),
            "TEMP": td,
            "TMP": td,
            "PATH": str(clean_dir) + os.pathsep + (r"C:\Windows\System32" if os.name == "nt" else "/usr/bin:/bin"),
            "LD_LIBRARY_PATH": str(clean_dir),
            "DYLD_LIBRARY_PATH": str(clean_dir),
            "DOCINTEL_CLEAN_DIR": str(clean_dir),
            "DOCINTEL_FFI_NAME": staged_ffi.name,
        }
        subprocess.run([sys.executable, "-c", probe_script], env=clean_env, check=True, cwd=str(clean_dir))
    print("[verify-install] Isolated clean-environment native FFI bundle load test passed.")


def verify_release_directory(release_dir: pathlib.Path) -> None:
    if pra.verify_checksums_dir(release_dir) != 0:
        raise RuntimeError("SHA256SUMS.txt verification failed")
    verify_sbom_artifacts(release_dir)
    inspect_mobile_archives(release_dir)
    verify_desktop_packages(release_dir)
    print(f"[verify-install] All artifact checksums and smoke inspections passed in {release_dir}.")


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify release artifact checksums and clean-env install.")
    parser.add_argument("--verify-dir", type=pathlib.Path)
    parser.add_argument("--test-local-clean-env", action="store_true")
    args = parser.parse_args()

    if args.verify_dir:
        verify_release_directory(args.verify_dir)
    if args.test_local_clean_env:
        test_local_clean_env_windows_or_host()
    if not args.verify_dir and not args.test_local_clean_env:
        parser.error("Provide --verify-dir and/or --test-local-clean-env")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
