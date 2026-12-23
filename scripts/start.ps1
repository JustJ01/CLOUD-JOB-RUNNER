# Build once with ./scripts/start.ps1. Use -Quick to reuse the local images.
param([switch]$Quick, [switch]$Observe)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    & "$PSScriptRoot/init-keys.ps1"
    $local = @('-p', 'cloudjobrunner', '-f', 'docker-compose.yml')
    if ($Observe) { $local += @('-f', 'docker-compose.observe.yml') }
    docker version --format '{{.Server.Version}}' | Out-Null
    if ($LASTEXITCODE) { throw 'Start Docker Desktop with Linux containers and retry.' }

    foreach ($lang in 'cpp','rust','python','java') {
        $image = "cloud-job-runner-$($lang):latest"
        if ($Quick) {
            docker image inspect --format '{{.Id}}' $image | Out-Null
            if ($LASTEXITCODE) { throw "Missing $image. Run ./scripts/start.ps1 without -Quick." }
        } else {
            docker build -t $image -f "runners/$lang/Dockerfile" runners
            if ($LASTEXITCODE) { throw "Failed to build $lang runner." }
        }
    }
    if (!$Quick) {
        docker compose @local build
        if ($LASTEXITCODE) { throw 'Could not build the API, worker or console.' }
    }
    if ($Observe) {
        docker compose @local pull prometheus grafana jaeger --policy missing
        if ($LASTEXITCODE) { throw 'Could not load monitoring images.' }
    }
    docker compose @local up -d --no-build
    if ($LASTEXITCODE) { throw 'Compose startup failed. On the first run, omit -Quick.' }

    $deadline = (Get-Date).AddSeconds(90)
    do {
        try {
            $health = Invoke-RestMethod http://127.0.0.1:8080/health -TimeoutSec 5
            if ($health.status -eq 'ok') {
                Write-Host 'Cloud Job Runner is ready at http://localhost:8080' -ForegroundColor Green
                Write-Host 'Paste the value after demo= from .local/api-keys into the console.'
                if ($Observe) { Write-Host 'Grafana http://localhost:3000/d/cjr and traces http://localhost:16686' }
                Write-Host 'Open Examples > Priority race for the live scheduling demo.'
                Write-Host 'Use ./scripts/stop.ps1 to stop services and keep the job history.'
                return
            }
        } catch {
            # Docker and the API may still be starting.
        }
        Start-Sleep -Seconds 2
    } while ((Get-Date) -lt $deadline)
    throw 'Console did not become ready. Run docker compose -p cloudjobrunner logs --tail 40 console api worker.'
} finally {
    Pop-Location
}
