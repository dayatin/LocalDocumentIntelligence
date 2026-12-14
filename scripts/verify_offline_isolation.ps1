# Stage 8.6.1 Windows Offline Network-Isolation Runner (REQ-SEC-001/002/008).
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    Write-Host "[1/3] Running compile-time network ban & license audit (cargo deny --offline check)..."
    cargo deny --offline check --hide-inclusion-graph
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[2/3] Executing offline E2E pipeline with live Win32 PID socket audit (--offline)..."
    $env:HTTP_PROXY = "http://192.0.2.1:9999"
    $env:HTTPS_PROXY = "http://192.0.2.1:9999"
    cargo test -p docintel-core --test offline_network_isolation --offline -- --nocapture
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[3/3] Offline isolation audit complete (0 PID sockets across full pipeline)."
} finally {
    Remove-Item Env:HTTP_PROXY -ErrorAction SilentlyContinue
    Remove-Item Env:HTTPS_PROXY -ErrorAction SilentlyContinue
    Pop-Location
}
