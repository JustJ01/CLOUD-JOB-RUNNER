$ErrorActionPreference = "Stop"

Write-Host "Checking formatting..." -ForegroundColor Cyan
cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "Running all unit tests and optional feature builds..." -ForegroundColor Cyan
cargo test --workspace --all-features --all-targets -j 1
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "Running Clippy with warnings denied..." -ForegroundColor Cyan
cargo clippy --workspace --all-features --all-targets -j 1 -- -D warnings
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "All host-side checks passed." -ForegroundColor Green
