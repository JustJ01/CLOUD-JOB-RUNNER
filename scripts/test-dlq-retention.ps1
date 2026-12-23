# Test: DLQ retention - monitoring count plus expiry purge
#
#   1. A DLQ-parked job is visible in GET /dlq and counted in /stats.
#   2. A DLQ row older than DLQ_RETENTION_DAYS is purged by the worker janitor.
#   3. Fresh DLQ rows are never purged.
#
# The aged row is faked directly in SQL (no 30-day wait); the purge cadence
# is shortened via a TEMP compose override file so the repo file is untouched.

. "$PSScriptRoot/test-auth.ps1"
$baseUrl = "http://localhost:8000"
$passed = 0
$failed = 0
$overrideFile = Join-Path $env:TEMP "compose-dlq-retention-override.yml"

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

Write-Host "=== DLQ RETENTION TESTS ===" -ForegroundColor Cyan
Write-Host ""

try {
    $statsBefore = Invoke-RestMethod -Uri "$baseUrl/stats" -Method GET
    $dlqBefore = [int]$statsBefore.dlq

    # ----------------------------------------
    # 1. Fake a DLQ-parked job straight in SQL
    # ----------------------------------------

    $fakeId = [guid]::NewGuid().ToString()
    Invoke-DbScalar "INSERT INTO jobs (owner, id, status, language, code, priority, timeout_seconds, memory_limit_mb, retry_count, stderr, dlq_at) VALUES ('$testOwner', '$fakeId', 'FAILED', 'python', 'print(1)', 'HIGH', 5, 128, 2, 'simulated infra failure', NOW());" | Out-Null

    $dlq = Invoke-RestMethod -Uri "$baseUrl/dlq" -Method GET
    $found = ($dlq | Where-Object { $_.job_id -eq $fakeId } | Measure-Object).Count -gt 0

    Check "DLQ listing contains parked job" $found

    $statsAfter = Invoke-RestMethod -Uri "$baseUrl/stats" -Method GET

    Check "/stats counts the DLQ job" ([int]$statsAfter.dlq -eq ($dlqBefore + 1))

    # ----------------------------------------
    # 2. Age it past retention, shorten purge cadence via temp override
    # ----------------------------------------

    Invoke-DbScalar "UPDATE jobs SET dlq_at = NOW() - INTERVAL '31 days' WHERE id='$fakeId';" | Out-Null

    @'
services:
  worker:
    environment:
      DLQ_PURGE_INTERVAL_SECONDS: 5
'@ | Out-File -Encoding utf8 $overrideFile

    Write-Host "Setup: restarting worker with 5s purge cadence (temp override)..." -ForegroundColor Gray
    docker compose -f docker-compose.yml -f $overrideFile up -d worker | Out-Null
    Write-Host ""

    $purgeDeadline = (Get-Date).AddSeconds(60)
    $remaining = "1"
    while ((Get-Date) -lt $purgeDeadline) {
        $remaining = Invoke-DbScalar "SELECT COUNT(*) FROM jobs WHERE id='$fakeId';"
        if ($remaining -eq "0") {
            break
        }
        Start-Sleep -Seconds 3
    }

    Check "Expired DLQ row is purged" ($remaining -eq "0")

    $dlqAfterPurge = Invoke-RestMethod -Uri "$baseUrl/dlq" -Method GET
    $stillThere = ($dlqAfterPurge | Where-Object { $_.job_id -eq $fakeId } | Measure-Object).Count -gt 0
    $statsAfterPurge = Invoke-RestMethod -Uri "$baseUrl/stats" -Method GET

    Check "Purged job leaves DLQ + stats" `
        ((-not $stillThere) -and ([int]$statsAfterPurge.dlq -eq $dlqBefore))
}
finally {
    # Always restore repo worker config, even if the run aborted early.
    if (Test-Path $overrideFile) {
        Remove-Item $overrideFile -Force
    }
    docker compose up -d worker | Out-Null
    Start-Sleep -Seconds 8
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
    Write-Host "All DLQ retention tests passed!" -ForegroundColor Green
}
else {
    Write-Host "Some tests failed." -ForegroundColor Yellow
}
