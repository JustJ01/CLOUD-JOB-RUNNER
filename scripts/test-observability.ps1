# Isolated lab only. The user's cloudjobrunner project is left untouched.
$ErrorActionPreference='Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
$oldFile=$env:COMPOSE_FILE
$oldProject=$env:COMPOSE_PROJECT_NAME
$oldKeys=$env:CJR_KEYS_FILE
try {
    & "$PSScriptRoot/init-keys.ps1"
    $env:COMPOSE_PROJECT_NAME='cjr-lab'
    $env:COMPOSE_FILE=@('docker-compose.yml','docker-compose.observe.yml','docker-compose.test-hook.yml') -join [IO.Path]::PathSeparator
    $env:CJR_KEYS_FILE='./.local/lab-keys'
    python -c "from pathlib import Path;import secrets; d=Path('.local'); (d/'lab-keys').write_text((d/'api-keys').read_text().rstrip()+'\nlabhook='+secrets.token_hex(32)+'\n'); (d/'hook-test').write_text(secrets.token_hex(32))"
    if ($LASTEXITCODE) {throw 'Lab credentials unavailable.'}
    docker compose up -d --build api worker prometheus grafana jaeger hook-test
    if ($LASTEXITCODE) {throw 'Lab startup failed.'}
    Start-Sleep 5
    python scripts/verify_ops.py
    if ($LASTEXITCODE) {throw 'Trace, metrics, dashboard or hook verification failed.'}
} finally {
    if ($env:COMPOSE_PROJECT_NAME -eq 'cjr-lab' -and (Test-Path .local/hook-test)) {
        docker compose down
    }
    $env:COMPOSE_FILE=$oldFile
    $env:COMPOSE_PROJECT_NAME=$oldProject
    $env:CJR_KEYS_FILE=$oldKeys
    Pop-Location
}
