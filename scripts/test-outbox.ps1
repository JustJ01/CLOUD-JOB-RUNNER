# Test: Transactional outbox - a queue failure can never strand a job
#
# Proof by simulated outage:
#   1. Normal path leaves no outbox residue (fast-path delete works).
#   2. With Redis down, submit still commits (202) and parks an outbox row.
#   3. When Redis returns, the relay publishes the row without any client retry.
#   4. The worker then executes the job exactly once (atomic claim dedupes
#      any duplicate the relay may have produced).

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

function Invoke-DbScalar {
    param([string]$Sql)

    $raw = docker compose exec -T postgres psql -U jobrunner -d jobrunner -tAc $Sql
    return ($raw | Out-String).Trim()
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

Write-Host "=== OUTBOX TESTS ===" -ForegroundColor Cyan
Write-Host ""

try {
    # ----------------------------------------
    # 1. Normal path: fast-path enqueue deletes the outbox row
    # ----------------------------------------

    $marker1 = "outbox-marker-normal-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
    $body = @{
        language = "python"
        code = "print('$marker1')"
        timeout = 5
        memory_limit = 128
        priority = "HIGH"
    } | ConvertTo-Json

    $job1 = Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body -ContentType "application/json"
    $final1 = Wait-ForCompletion $job1.job_id
    $residue1 = Invoke-DbScalar "SELECT COUNT(*) FROM outbox WHERE job_id='$($job1.job_id)';"

    Check "Normal submit completes with no outbox residue" `
        ($final1.status -eq "COMPLETED" -and $residue1 -eq "0")

    # ----------------------------------------
    # 2. Outage: Redis down, submit still commits + parks outbox row
    # ----------------------------------------

    Write-Host "Setup: stopping worker and Redis (simulated outage)..." -ForegroundColor Gray
    docker compose stop worker | Out-Null
    docker compose stop redis | Out-Null
    Start-Sleep -Seconds 2
    Write-Host ""

    $marker2 = "outbox-marker-outage-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
    $body2 = @{
        language = "python"
        code = "print('$marker2')"
        timeout = 5
        memory_limit = 128
        priority = "HIGH"
    } | ConvertTo-Json

    # Enqueue must fail, but the transaction commits: still 202, not 500.
    $job2 = Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body2 -ContentType "application/json"

    $rowId = Invoke-DbScalar "SELECT id FROM jobs WHERE code LIKE '%$marker2%' ORDER BY created_at DESC LIMIT 1;"
    $rowStatus = Invoke-DbScalar "SELECT status FROM jobs WHERE id='$rowId';"
    $outboxCount = Invoke-DbScalar "SELECT COUNT(*) FROM outbox WHERE job_id='$rowId';"

    Check "DB commit survives queue outage (202 + QUEUED row + outbox row)" `
        ($job2.job_id -eq $rowId -and $rowStatus -eq "QUEUED" -and $outboxCount -eq "1")

    # ----------------------------------------
    # 3. Relay recovers the row once Redis returns (no client retry)
    # ----------------------------------------

    Write-Host "Setup: restoring Redis, waiting for relay..." -ForegroundColor Gray
    docker compose start redis | Out-Null

    $relayDeadline = (Get-Date).AddSeconds(45)
    $relayed = "1"
    while ((Get-Date) -lt $relayDeadline) {
        $relayed = Invoke-DbScalar "SELECT COUNT(*) FROM outbox WHERE job_id='$rowId';"
        if ($relayed -eq "0") {
            break
        }
        Start-Sleep -Seconds 2
    }

    Check "Relay publishes parked row after outage" ($relayed -eq "0")

    # ----------------------------------------
    # 4. Worker executes the recovered job exactly once
    # ----------------------------------------

    docker compose start worker | Out-Null

    $final2 = Wait-ForCompletion $rowId
    $result2 = Invoke-RestMethod -Uri "$baseUrl/jobs/$rowId/result" -Method GET

    Check "Recovered job executes once with correct output" `
        ($final2.status -eq "COMPLETED" -and $final2.retry_count -eq 0 `
         -and $result2.stdout -like "*$marker2*")
}
finally {
    # Always restore services, even if the run aborted early.
    docker compose start redis | Out-Null
    docker compose start worker | Out-Null
}

# ----------------------------------------
# Summary
# ----------------------------------------

Write-Host "=== TEST SUMMARY ===" -ForegroundColor Cyan
Write-Host ""
Write-Host "Passed: $passed" -ForegroundColor Green
Write-Host "Failed: $failed" -ForegroundColor Red
Write-Host ""

if ($failed -eq 0) {
    Write-Host "All outbox tests passed!" -ForegroundColor Green
}
else {
    Write-Host "Some tests failed." -ForegroundColor Yellow
}
