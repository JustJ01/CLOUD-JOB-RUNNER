# Test: Dead Letter Queue - exhausted infra retries land in the DLQ and can be redriven
#
# Simulates an infrastructure outage by removing a runner image (docker fails
# fast -> retryable), waits for the job to exhaust retries into the DLQ,
# verifies visibility, restores the image, redrives, and verifies completion.

. "$PSScriptRoot/test-auth.ps1"
$baseUrl = "http://localhost:8000"
$passed = 0
$failed = 0

function Check {
    param(
        [string]$Name,
        [bool]$Condition
    )

    Write-Host "Test: $Name" -ForegroundColor Yellow
    if ($Condition) {
        Write-Host "  PASS" -ForegroundColor Green
        $script:passed++
    }
    else {
        Write-Host "  FAIL" -ForegroundColor Red
        $script:failed++
    }
    Write-Host ""
}

function Wait-ForDlq {
    param(
        [string]$JobId,
        [int]$MaxWaitSeconds = 60
    )

    $deadline = (Get-Date).AddSeconds($MaxWaitSeconds)
    while ((Get-Date) -lt $deadline) {
        $detail = Invoke-RestMethod -Uri "$baseUrl/jobs/$JobId" -Method GET
        if ($null -ne $detail.dlq_at) {
            return $detail
        }
        Start-Sleep -Milliseconds 1000
    }
    throw "Job $JobId did not enter DLQ within $MaxWaitSeconds seconds"
}

function Wait-ForCompletion {
    param(
        [string]$JobId,
        [int]$MaxWaitSeconds = 30
    )

    $deadline = (Get-Date).AddSeconds($MaxWaitSeconds)
    while ((Get-Date) -lt $deadline) {
        $detail = Invoke-RestMethod -Uri "$baseUrl/jobs/$JobId" -Method GET
        if ($detail.status -in @("COMPLETED", "FAILED", "TIMEOUT", "CANCELLED")) {
            return $detail
        }
        Start-Sleep -Milliseconds 500
    }
    throw "Job $JobId did not finish within $MaxWaitSeconds seconds"
}

Write-Host "=== DLQ TESTS ===" -ForegroundColor Cyan
Write-Host ""

$script:imageRemoved = $false
try {

# ----------------------------------------
# 0. Simulate infra outage: remove runner image while worker is down
# ----------------------------------------

Write-Host "Setup: clearing lingering job containers..." -ForegroundColor Gray
docker compose stop worker | Out-Null
foreach ($img in @("cloud-job-runner-python", "cloud-job-runner-cpp", "cloud-job-runner-rust", "cloud-job-runner-java")) {
    $stale = docker ps -q --filter "ancestor=${img}:latest"
    foreach ($cid in $stale) {
        if ($cid) { docker rm -f $cid | Out-Null }
    }
}

Write-Host "Setup: removing python runner image (simulated infra outage)" -ForegroundColor Gray
docker rmi cloud-job-runner-python:latest | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "could not remove python runner image"
}
$script:imageRemoved = $true
docker compose start worker | Out-Null
Start-Sleep -Seconds 3
Write-Host ""

# ----------------------------------------
# 1. Submit job - docker fails -> retried -> exhausted -> DLQ
# ----------------------------------------

$body = @{
    language = "python"
    code = 'print("dlq-marker-123")'
    timeout = 5
    memory_limit = 128
    priority = "HIGH"
} | ConvertTo-Json

$job = Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body -ContentType "application/json"
$script:dlqJobId = $job.job_id

$detail = Wait-ForDlq $job.job_id

Check "Exhausted retries land in DLQ" `
    ($detail.status -eq "FAILED" -and $detail.retry_count -eq 2 -and $null -ne $detail.dlq_at)

# ----------------------------------------
# 2. Visible in GET /dlq
# ----------------------------------------

$dlq = Invoke-RestMethod -Uri "$baseUrl/dlq" -Method GET
$found = ($dlq | Where-Object { $_.job_id -eq $job.job_id } | Measure-Object).Count -gt 0

Check "DLQ listing contains job" $found

# ----------------------------------------
# 3. Redrive unknown job -> 404
# ----------------------------------------

$notFound = $false
try {
    Invoke-RestMethod -Uri "$baseUrl/dlq/00000000-0000-0000-0000-000000000000/redrive" -Method POST | Out-Null
}
catch {
    $notFound = $_.Exception.Response.StatusCode -eq 404
}

Check "Redrive unknown job returns 404" $notFound

# ----------------------------------------
# 4. Restore infrastructure
# ----------------------------------------

Write-Host "Setup: rebuilding python runner image (infra recovered)" -ForegroundColor Gray
docker build -t cloud-job-runner-python:latest -f runners/python/Dockerfile runners | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "failed to rebuild python runner image"
}
Write-Host ""

# ----------------------------------------
# 5. Redrive the dead-lettered job
# ----------------------------------------

$redrive = Invoke-RestMethod -Uri "$baseUrl/dlq/$($job.job_id)/redrive" -Method POST

Check "Redrive accepted" ($redrive.status -eq "QUEUED")

$final = Wait-ForCompletion $job.job_id

Check "Redriven job completes cleanly" `
    ($final.status -eq "COMPLETED" -and $final.retry_count -eq 0 -and $null -eq $final.dlq_at)

$result = Invoke-RestMethod -Uri "$baseUrl/jobs/$($job.job_id)/result" -Method GET

Check "Redriven output correct" ($result.stdout -like "*dlq-marker-123*")

# ----------------------------------------
# 6. Redriven job leaves the DLQ
# ----------------------------------------

$dlqAfter = Invoke-RestMethod -Uri "$baseUrl/dlq" -Method GET
$stillThere = ($dlqAfter | Where-Object { $_.job_id -eq $job.job_id } | Measure-Object).Count -gt 0

Check "Redriven job leaves DLQ" (-not $stillThere)

# ----------------------------------------
# 7. Redrive non-DLQ job -> 409
# ----------------------------------------

$conflict = $false
try {
    Invoke-RestMethod -Uri "$baseUrl/dlq/$($job.job_id)/redrive" -Method POST | Out-Null
}
catch {
    $conflict = $_.Exception.Response.StatusCode -eq 409
}

Check "Redrive non-DLQ job returns 409" $conflict

# ----------------------------------------
# Summary
# ----------------------------------------

Write-Host "=== TEST SUMMARY ===" -ForegroundColor Cyan
Write-Host ""
Write-Host "Passed: $passed" -ForegroundColor Green
Write-Host "Failed: $failed" -ForegroundColor Red
Write-Host ""

if ($failed -eq 0) {
    Write-Host "All DLQ tests passed!" -ForegroundColor Green
}
else {
    Write-Host "Some tests failed." -ForegroundColor Yellow
}

}
finally {
    # Always restore infrastructure, even if the run aborted early.
    if ($script:imageRemoved) {
        $exists = docker images -q cloud-job-runner-python:latest
        if (-not $exists) {
            Write-Host "Restore: rebuilding python runner image..." -ForegroundColor Gray
            docker build -t cloud-job-runner-python:latest -f runners/python/Dockerfile runners | Out-Null
        }
    }
    docker compose start worker | Out-Null
}
