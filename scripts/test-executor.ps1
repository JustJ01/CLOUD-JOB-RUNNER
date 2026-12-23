# Test: Batch executor - direct toolchain execution with atomic guards
#
# The executor runs the same runner.sh scripts as the Docker runners (via
# bash, no nested Docker) and finalizes through conditional DB updates.
# Worker is stopped for determinism; rows are promoted to RUNNING manually
# exactly as a claim would (status + nonce), mirroring Batch parameters.

. "$PSScriptRoot/test-auth.ps1"
$baseUrl = "http://localhost:8000"
$passed = 0
$failed = 0
$lastExecLog = ""

function Check {
    param(
        [string]$Name,
        [bool]$Condition,
        [string]$Detail = ""
    )

    Write-Host "Test: $Name" -ForegroundColor Yellow
    if ($Condition) {
        Write-Host "  PASS" -ForegroundColor Green
        $script:passed++
    }
    else {
        Write-Host "  FAIL" -ForegroundColor Red
        if ($Detail) {
            Write-Host "  --- executor log ---" -ForegroundColor Gray
            Write-Host $Detail -ForegroundColor Gray
        }
        $script:failed++
    }
    Write-Host ""
}

function Invoke-DbScalar {
    param([string]$Sql)

    $raw = docker compose exec -T postgres psql -U jobrunner -d jobrunner -tAc $Sql
    return ($raw | Out-String).Trim()
}

function Submit-Job {
    param(
        [string]$Language,
        [string]$Code,
        [int]$Timeout = 5,
        [int]$Memory = 128
    )

    $body = @{
        language = $Language
        code = $Code
        timeout = $Timeout
        memory_limit = $Memory
        priority = "HIGH"
    } | ConvertTo-Json

    return Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body -ContentType "application/json"
}

function Promote-Job {
    param([string]$JobId, [int]$Nonce)

    # Mirror a worker claim: RUNNING + fresh nonce generation.
    Invoke-DbScalar "UPDATE jobs SET status='RUNNING', started_at=NOW(), batch_nonce=$Nonce WHERE id='$JobId';" | Out-Null
}

function Invoke-Executor {
    param(
        [string]$JobId,
        [string]$Nonce,
        [int]$Attempt = 1,
        [int]$MaxAttempts = 3,
        [string]$RunnerDir = "/runners"
    )

    $script:lastExecLog = docker run --rm --network $script:execNet `
        -e "DATABASE_URL=postgresql://jobrunner:jobrunner@postgres:5432/jobrunner" `
        -e "JOB_ID=$JobId" `
        -e "BATCH_NONCE=$Nonce" `
        -e "AWS_BATCH_JOB_ATTEMPT=$Attempt" `
        -e "BATCH_MAX_ATTEMPTS=$MaxAttempts" `
        -e "RUNNER_SCRIPT_DIR=$RunnerDir" `
        -e "STORAGE_BACKEND=local" `
        cloud-job-runner-executor:local 2>&1 | Out-String
    return $LASTEXITCODE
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

Write-Host "=== BATCH EXECUTOR TESTS ===" -ForegroundColor Cyan
Write-Host ""

try {
    $script:execNet = docker network ls --format "{{.Name}}" |
        Where-Object { $_ -like "*cloudjobrunner*" } | Select-Object -First 1
    if (-not $script:execNet) {
        throw "compose network not found"
    }

    # ----------------------------------------
    # 0. Worker claim bumps batch_nonce (local mode proves shared SQL)
    # ----------------------------------------

    $nonceJob = Submit-Job "python" 'print("nonce-probe")'
    $nonceFinal = Wait-ForCompletion $nonceJob.job_id
    $nonceVal = Invoke-DbScalar "SELECT batch_nonce FROM jobs WHERE id='$($nonceJob.job_id)';"

    Check "Worker claim bumps batch_nonce" `
        ($nonceFinal.status -eq "COMPLETED" -and [int]$nonceVal -ge 1)

    Write-Host "Setup: stopping worker for deterministic rows..." -ForegroundColor Gray
    docker compose stop worker | Out-Null
    Write-Host ""

    # ----------------------------------------
    # 1. Successful execution -> COMPLETED, exit 0
    # ----------------------------------------

    $okJob = Submit-Job "python" 'print("executor-marker-1")'
    Promote-Job $okJob.job_id 3
    $code1 = Invoke-Executor $okJob.job_id "3"
    $res1 = Invoke-RestMethod -Uri "$baseUrl/jobs/$($okJob.job_id)/result" -Method GET

    Check "Successful execution persists COMPLETED" `
        ($code1 -eq 0 -and $res1.status -eq "COMPLETED" -and $res1.stdout -like "*executor-marker-1*") `
        $script:lastExecLog

    # ----------------------------------------
    # 2. Compilation failure -> FAILED, not retried, exit 0
    # ----------------------------------------

    $cmpJob = Submit-Job "rust" 'fn main() { this_is_invalid_rust'
    Promote-Job $cmpJob.job_id 1
    $code2 = Invoke-Executor $cmpJob.job_id "1"
    $det2 = Invoke-RestMethod -Uri "$baseUrl/jobs/$($cmpJob.job_id)" -Method GET

    Check "Compilation failure persists FAILED without retry" `
        ($code2 -eq 0 -and $det2.status -eq "FAILED" -and $det2.retry_count -eq 0) `
        $script:lastExecLog

    # ----------------------------------------
    # 3. Runtime failure -> FAILED with exit code, exit 0
    # ----------------------------------------

    $runJob = Submit-Job "python" 'print(1/0)'
    Promote-Job $runJob.job_id 2
    $code3 = Invoke-Executor $runJob.job_id "2"
    $res3 = Invoke-RestMethod -Uri "$baseUrl/jobs/$($runJob.job_id)/result" -Method GET

    Check "Runtime failure persists FAILED with exit code" `
        ($code3 -eq 0 -and $res3.status -eq "FAILED" -and $res3.exit_code -eq 1) `
        $script:lastExecLog

    # ----------------------------------------
    # 4. Timeout -> TIMEOUT, exit 0
    # ----------------------------------------

    $tmoJob = Submit-Job "python" 'import time; time.sleep(30)' -Timeout 2
    Promote-Job $tmoJob.job_id 1
    $code4 = Invoke-Executor $tmoJob.job_id "1"
    $res4 = Invoke-RestMethod -Uri "$baseUrl/jobs/$($tmoJob.job_id)/result" -Method GET

    Check "Timeout persists TIMEOUT" `
        ($code4 -eq 0 -and $res4.status -eq "TIMEOUT") `
        $script:lastExecLog

    # ----------------------------------------
    # 5. Missing job -> exit 2
    # ----------------------------------------

    $code5 = Invoke-Executor "00000000-0000-0000-0000-000000000000" "1"

    Check "Missing job refused with exit 2" ($code5 -eq 2) $script:lastExecLog

    # ----------------------------------------
    # 6. Terminal row is never overwritten (uses job from test 1)
    # ----------------------------------------

    $before = Invoke-RestMethod -Uri "$baseUrl/jobs/$($okJob.job_id)/result" -Method GET
    $code6 = Invoke-Executor $okJob.job_id "3"
    $after = Invoke-RestMethod -Uri "$baseUrl/jobs/$($okJob.job_id)/result" -Method GET

    Check "Terminal result is immutable" `
        ($code6 -eq 2 -and $after.status -eq "COMPLETED" -and $after.stdout -eq $before.stdout) `
        $script:lastExecLog

    # ----------------------------------------
    # 7. Stale nonce is refused, row untouched
    # ----------------------------------------

    $staleJob = Submit-Job "python" 'print("stale")'
    Promote-Job $staleJob.job_id 9
    $code7 = Invoke-Executor $staleJob.job_id "4"
    $det7 = Invoke-RestMethod -Uri "$baseUrl/jobs/$($staleJob.job_id)" -Method GET
    # Tidy up so no RUNNING row lingers for later suites.
    Invoke-DbScalar "UPDATE jobs SET status='FAILED', completed_at=NOW() WHERE id='$($staleJob.job_id)';" | Out-Null

    Check "Stale nonce refused, row untouched" `
        ($code7 -eq 2 -and $det7.status -eq "RUNNING") `
        $script:lastExecLog

    # ----------------------------------------
    # 8. Unsupported language is refused, not executed
    # ----------------------------------------

    $badId = [guid]::NewGuid().ToString()
    Invoke-DbScalar "INSERT INTO jobs (owner, id, status, language, code, priority, timeout_seconds, memory_limit_mb, retry_count, batch_nonce, started_at) VALUES ('$testOwner', '$badId', 'RUNNING', 'cobol', 'print(1)', 'HIGH', 5, 128, 0, 1, NOW());" | Out-Null
    $code8 = Invoke-Executor $badId "1"
    $det8 = Invoke-RestMethod -Uri "$baseUrl/jobs/$badId" -Method GET
    Invoke-DbScalar "UPDATE jobs SET status='FAILED', completed_at=NOW() WHERE id='$badId';" | Out-Null

    Check "Unsupported language refused with exit 2" `
        ($code8 -eq 2 -and $det8.status -eq "RUNNING") `
        $script:lastExecLog

    # ----------------------------------------
    # 9. Large output is bounded before persistence
    # ----------------------------------------

    $bigJob = Submit-Job "python" "print('y' * 100000)"
    Promote-Job $bigJob.job_id 1
    $code9 = Invoke-Executor $bigJob.job_id "1"
    $res9 = Invoke-RestMethod -Uri "$baseUrl/jobs/$($bigJob.job_id)/result" -Method GET

    Check "Large output is capped at 64 KiB" `
        ($code9 -eq 0 -and $res9.status -eq "COMPLETED" -and $res9.stdout.Length -eq 65536) `
        $script:lastExecLog

    # ----------------------------------------
    # 10. An active executor lease blocks a concurrent duplicate
    # ----------------------------------------

    $leaseJob = Submit-Job "python" 'print("lease")'
    Promote-Job $leaseJob.job_id 7
    $leaseToken = [guid]::NewGuid().ToString()
    Invoke-DbScalar "UPDATE jobs SET executor_token='$leaseToken', executor_lease_until=NOW() + interval '5 minutes' WHERE id='$($leaseJob.job_id)';" | Out-Null
    $code10 = Invoke-Executor $leaseJob.job_id "7"
    $det10 = Invoke-RestMethod -Uri "$baseUrl/jobs/$($leaseJob.job_id)" -Method GET
    Invoke-DbScalar "UPDATE jobs SET status='FAILED', completed_at=NOW(), executor_token=NULL, executor_lease_until=NULL WHERE id='$($leaseJob.job_id)';" | Out-Null

    Check "Active executor lease rejects concurrent duplicate as transient" `
        ($code10 -eq 1 -and $det10.status -eq "RUNNING") `
        $script:lastExecLog

    # ----------------------------------------
    # 11. Final transient Batch attempt enters the DLQ
    # ----------------------------------------

    $exhaustedJob = Submit-Job "python" 'print("never-runs")'
    Promote-Job $exhaustedJob.job_id 4
    $code11 = Invoke-Executor $exhaustedJob.job_id "4" -Attempt 3 -MaxAttempts 3 -RunnerDir "/missing"
    $det11 = Invoke-RestMethod -Uri "$baseUrl/jobs/$($exhaustedJob.job_id)" -Method GET

    Check "Final transient Batch attempt is dead-lettered" `
        ($code11 -eq 1 -and $det11.status -eq "FAILED" -and $null -ne $det11.dlq_at) `
        $script:lastExecLog
}
finally {
    # Always restore the worker, even if the run aborted early.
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
    Write-Host "All executor tests passed!" -ForegroundColor Green
}
else {
    Write-Host "Some tests failed." -ForegroundColor Yellow
}
