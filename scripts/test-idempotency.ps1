# Test: Idempotency - Same job cannot execute twice
#
# Deterministic order: stop the worker FIRST so the submitted job stays
# QUEUED, then inject duplicate queue entries, then let the worker drain them.
# The atomic claim (UPDATE ... WHERE status='QUEUED') collapses duplicates
# into a single execution.

. "$PSScriptRoot/test-auth.ps1"
$baseUrl = "http://localhost:8000"

Write-Host "=== IDEMPOTENCY TEST ===" -ForegroundColor Cyan
Write-Host ""

$testFailed = $false

# 1. Stop the worker before submitting so the job cannot be claimed early
Write-Host "1. Stopping worker..." -ForegroundColor Yellow
docker compose stop worker | Out-Null
Start-Sleep -Seconds 2

try {
    # 2. Submit a job - it must stay QUEUED while the worker is down
    Write-Host ""
    Write-Host "2. Submitting job (worker is down)..." -ForegroundColor Yellow
    $body = @{
        language = "rust"
        code = 'fn main() { println!("Hello"); }'
        timeout = 5
        memory_limit = 256
        priority = "HIGH"
    } | ConvertTo-Json

    $job = Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body -ContentType "application/json"
    $jobId = $job.job_id
    Write-Host "   Job ID: $jobId" -ForegroundColor Gray

    $status = Invoke-RestMethod -Uri "$baseUrl/jobs/$jobId" -Method GET
    if ($status.status -ne "QUEUED") {
        throw "expected QUEUED while worker is down, got $($status.status)"
    }
    Write-Host "   Status: QUEUED (as expected, worker is down)" -ForegroundColor Gray

    # 3. Inject duplicate queue messages for the same job ID
    Write-Host ""
    Write-Host "3. Simulating duplicate queue messages..." -ForegroundColor Yellow
    docker compose exec -T redis redis-cli LPUSH jobs:HIGH $jobId | Out-Null
    docker compose exec -T redis redis-cli LPUSH jobs:HIGH $jobId | Out-Null
    docker compose exec -T redis redis-cli LPUSH jobs:HIGH $jobId | Out-Null
    Write-Host "   Pushed job ID 3 additional times to queue" -ForegroundColor Gray

    # 4. Start the worker and poll for a terminal state (no fixed sleep)
    Write-Host ""
    Write-Host "4. Starting worker..." -ForegroundColor Yellow
    docker compose start worker | Out-Null

    $deadline = (Get-Date).AddSeconds(30)
    $final = $null
    while ((Get-Date) -lt $deadline) {
        $final = Invoke-RestMethod -Uri "$baseUrl/jobs/$jobId" -Method GET
        if ($final.status -in @("COMPLETED", "FAILED", "TIMEOUT", "CANCELLED")) {
            break
        }
        Start-Sleep -Milliseconds 500
    }

    # 5. Duplicates must collapse into exactly one execution
    Write-Host ""
    Write-Host "5. Checking final status..." -ForegroundColor Yellow
    if ($final.status -eq "COMPLETED" -and $final.retry_count -eq 0) {
        Write-Host "   Status: COMPLETED, retry_count: 0" -ForegroundColor Green
    }
    else {
        throw "expected COMPLETED/retry_count=0, got $($final.status)/$($final.retry_count)"
    }

    # 6. Duplicate entries must have drained harmlessly (nothing re-ran)
    $high = docker compose exec -T redis redis-cli LLEN jobs:HIGH
    $medium = docker compose exec -T redis redis-cli LLEN jobs:MEDIUM
    $low = docker compose exec -T redis redis-cli LLEN jobs:LOW
    if ([int]$high -ne 0 -or [int]$medium -ne 0 -or [int]$low -ne 0) {
        throw "queues not drained: HIGH=$high MEDIUM=$medium LOW=$low"
    }
    Write-Host "   Queues drained, no duplicate execution" -ForegroundColor Green

    # 7. A crash-window delivery parked in Redis processing must be restored
    # when the worker starts again.
    Write-Host ""
    Write-Host "7. Checking unacknowledged Redis delivery recovery..." -ForegroundColor Yellow
    docker compose stop worker | Out-Null
    $recoveryBody = @{
        language = "python"
        code = 'print("processing-recovery")'
        timeout = 5
        memory_limit = 128
        priority = "HIGH"
    } | ConvertTo-Json
    $recoveryJob = Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $recoveryBody -ContentType "application/json"
    $moved = docker compose exec -T redis redis-cli RPOPLPUSH jobs:HIGH jobs:PROCESSING:HIGH
    if (($moved | Out-String).Trim() -ne $recoveryJob.job_id) {
        throw "failed to stage job in Redis processing list"
    }
    docker compose start worker | Out-Null
    $recoveryDeadline = (Get-Date).AddSeconds(30)
    $recovered = $null
    while ((Get-Date) -lt $recoveryDeadline) {
        $recovered = Invoke-RestMethod -Uri "$baseUrl/jobs/$($recoveryJob.job_id)" -Method GET
        if ($recovered.status -in @("COMPLETED", "FAILED", "TIMEOUT", "CANCELLED")) { break }
        Start-Sleep -Milliseconds 500
    }
    if ($recovered.status -ne "COMPLETED") {
        throw "processing-list recovery did not complete job; status=$($recovered.status)"
    }
    $processing = docker compose exec -T redis redis-cli LLEN jobs:PROCESSING:HIGH
    if ([int]$processing -ne 0) {
        throw "processing list not acknowledged after recovery: $processing"
    }
    Write-Host "   Unacknowledged delivery recovered and acknowledged" -ForegroundColor Green

    Write-Host ""
    Write-Host "PASS: Duplicate and crash-window deliveries are safe" -ForegroundColor Green
}
catch {
    $testFailed = $true
    Write-Host ""
    Write-Host "FAIL: $($_.Exception.Message)" -ForegroundColor Red
}
finally {
    # Always restore the worker, even on failure
    docker compose start worker | Out-Null
}

Write-Host ""
