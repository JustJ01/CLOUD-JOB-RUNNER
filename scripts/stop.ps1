# Target only the local demo. Keep the PostgreSQL volume.
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    docker compose -p cloudjobrunner -f docker-compose.yml -f docker-compose.observe.yml down
    if ($LASTEXITCODE) { throw 'Could not stop the local demo.' }
    Write-Host 'Local demo stopped. PostgreSQL history is preserved.'
} finally {
    Pop-Location
}
