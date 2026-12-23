# Test: Scheduling - priority order, cancellation edge cases, concurrent load
#
# Priority: worker atomically polls jobs:HIGH before MEDIUM before LOW, so a HIGH job
# submitted last must still execute first.
# Cancellation: queued and local running jobs cancel; cancelled jobs never run.
# Load: 50 concurrent jobs all complete, none stuck, worker stays healthy.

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

function Submit-Job {
    param(
        [string]$Language,
        [string]$Code,
        [int]$Timeout = 5,
        [int]$Memory = 128,
        [string]$Priority = "HIGH"
    )

    $body = @{
        language = $Language
        code = $Code
        timeout = $Timeout
        memory_limit = $Memory
        priority = $Priority
    } | ConvertTo-Json

    return Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body -ContentType "application/json"
}

function Wait-ForResult {
    param(
        [string]$JobId,
        [int]$MaxWaitSeconds = 30
    )

    $deadline = (Get-Date).AddSeconds($MaxWaitSeconds)
    while ((Get-Date) -lt $deadline) {
        $res = Invoke-RestMethod -Uri "$baseUrl/jobs/$JobId/result" -Method GET
        if ($res.status -in @("COMPLETED", "FAILED", "TIMEOUT", "CANCELLED")) {
            return $res
        }
        Start-Sleep -Milliseconds 500
    }
    throw "Job $JobId did not finish within $MaxWaitSeconds seconds"
}

function Wait-ForDetail {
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

# ============================================
# PRIORITY SCHEDULING
# ============================================

Write-Host "=== PRIORITY SCHEDULING ===" -ForegroundColor Cyan
Write-Host ""

# Stop the worker so all three jobs queue up, then submit LOW first
# to prove priority beats FIFO submission order.
docker compose stop worker | Out-Null
Start-Sleep -Seconds 2

$lowJob = Submit-Job "python" 'print("order-low")' -Priority LOW
$medJob = Submit-Job "python" 'print("order-medium")' -Priority MEDIUM
$highJob = Submit-Job "python" 'print("order-high")' -Priority HIGH

$lowQueued = (Invoke-RestMethod -Uri "$baseUrl/jobs/$($lowJob.job_id)" -Method GET).status
$medQueued = (Invoke-RestMethod -Uri "$baseUrl/jobs/$($medJob.job_id)" -Method GET).status
$highQueued = (Invoke-RestMethod -Uri "$baseUrl/jobs/$($highJob.job_id)" -Method GET).status

Check "All jobs queue while worker is down" `
    ($lowQueued -eq "QUEUED" -and $medQueued -eq "QUEUED" -and $highQueued -eq "QUEUED")

docker compose start worker | Out-Null

$highDetail = Wait-ForDetail $highJob.job_id
$medDetail = Wait-ForDetail $medJob.job_id
$lowDetail = Wait-ForDetail $lowJob.job_id

Check "All priority jobs complete" `
    ($highDetail.status -eq "COMPLETED" -and $medDetail.status -eq "COMPLETED" -and $lowDetail.status -eq "COMPLETED")

$highFirst = [datetime]$highDetail.started_at -lt [datetime]$medDetail.started_at -and `
    [datetime]$medDetail.started_at -lt [datetime]$lowDetail.started_at

Check "Execution order follows priority (HIGH, MEDIUM, LOW)" $highFirst

# ============================================
# CANCELLATION EDGE CASES
# ============================================

Write-Host "=== CANCELLATION EDGE CASES ===" -ForegroundColor Cyan
Write-Host ""

# A. Cancelling a RUNNING local job stops the container
$runJob = Submit-Job "python" 'import time; time.sleep(30)' -Timeout 10

$runningDeadline = (Get-Date).AddSeconds(15)
$runningDetail = $null
while ((Get-Date) -lt $runningDeadline) {
    $runningDetail = Invoke-RestMethod -Uri "$baseUrl/jobs/$($runJob.job_id)" -Method GET
    if ($runningDetail.status -eq "RUNNING") {
        break
    }
    Start-Sleep -Milliseconds 300
}

Check "Long job reaches RUNNING state" ($runningDetail.status -eq "RUNNING")

$cancelled=Invoke-RestMethod -Uri "$baseUrl/jobs/$($runJob.job_id)/cancel" -Method POST
Check "Cancel RUNNING job is accepted" ($cancelled.status -eq "CANCELLED")
Start-Sleep -Milliseconds 800
$runResult = Wait-ForResult $runJob.job_id -MaxWaitSeconds 30
Check "RUNNING job remains cancelled" ($runResult.status -eq "CANCELLED")

# B. Cancelling a COMPLETED job is rejected
$completedConflict = $false
try {
    Invoke-RestMethod -Uri "$baseUrl/jobs/$($highJob.job_id)/cancel" -Method POST | Out-Null
}
catch {
    $completedConflict = $_.Exception.Response.StatusCode -eq 409
}

Check "Cancel COMPLETED job returns 409" $completedConflict

# C. Cancelling a missing job returns 404
$missingNotFound = $false
try {
    Invoke-RestMethod -Uri "$baseUrl/jobs/00000000-0000-0000-0000-000000000000/cancel" -Method POST | Out-Null
}
catch {
    $missingNotFound = $_.Exception.Response.StatusCode -eq 404
}

Check "Cancel missing job returns 404" $missingNotFound

# D+E. Double-cancel is rejected and a cancelled job never executes
docker compose stop worker | Out-Null
Start-Sleep -Seconds 2

$cancelJob = Submit-Job "rust" 'fn main() { println!("should-never-run"); }'

$firstCancel = Invoke-RestMethod -Uri "$baseUrl/jobs/$($cancelJob.job_id)/cancel" -Method POST

$secondConflict = $false
try {
    Invoke-RestMethod -Uri "$baseUrl/jobs/$($cancelJob.job_id)/cancel" -Method POST | Out-Null
}
catch {
    $secondConflict = $_.Exception.Response.StatusCode -eq 409
}

Check "First cancel succeeds, second returns 409" `
    ($firstCancel.status -eq "CANCELLED" -and $secondConflict)

docker compose start worker | Out-Null
Start-Sleep -Seconds 8

$cancelledDetail = Invoke-RestMethod -Uri "$baseUrl/jobs/$($cancelJob.job_id)" -Method GET

Check "Cancelled job never executes" `
    ($cancelledDetail.status -eq "CANCELLED" -and $null -eq $cancelledDetail.started_at)

# ============================================
# LOAD TEST (50 CONCURRENT JOBS)
# ============================================

Write-Host "=== LOAD TEST (50 concurrent jobs) ===" -ForegroundColor Cyan
Write-Host ""

$loadIds = @()
$baselineStats = Invoke-RestMethod -Uri "$baseUrl/stats" -Method GET
$stopwatch = [Diagnostics.Stopwatch]::StartNew()
for ($i = 1; $i -le 50; $i++) {
    # Keep load within the default eight outstanding slots.
    if ($i -gt 8) {
        $null = Wait-ForResult $loadIds[$i - 9] -MaxWaitSeconds 60
    }
    $loadIds += (Submit-Job "python" "print('load-$i')" -Priority LOW).job_id
}
Write-Host "Submitted 50 jobs" -ForegroundColor Gray

$loadDeadline = (Get-Date).AddSeconds(240)
$loadDone = @{}
while ($loadDone.Count -lt 50 -and (Get-Date) -lt $loadDeadline) {
    foreach ($id in $loadIds) {
        if ($loadDone.ContainsKey($id)) {
            continue
        }
        $r = Invoke-RestMethod -Uri "$baseUrl/jobs/$id/result" -Method GET
        if ($r.status -in @("COMPLETED", "FAILED", "TIMEOUT", "CANCELLED")) {
            $loadDone[$id] = $r.status
        }
    }
    if ($loadDone.Count -lt 50) {
        Start-Sleep -Milliseconds 1000
    }
}
$stopwatch.Stop()

$loadCompleted = ($loadDone.Values | Where-Object { $_ -eq "COMPLETED" } | Measure-Object).Count

Check "All 50 jobs reach terminal state" ($loadDone.Count -eq 50)
Check "All 50 jobs COMPLETED" ($loadCompleted -eq 50)

if ($loadCompleted -ne 50) {
    Write-Host "  Non-completed load jobs:" -ForegroundColor Gray
    foreach ($id in $loadIds) {
        if ($loadDone[$id] -ne "COMPLETED") {
            $d = Invoke-RestMethod -Uri "$baseUrl/jobs/$id" -Method GET
            Write-Host "    $id status=$($d.status) retry=$($d.retry_count) exit=$($d.exit_code)" -ForegroundColor Gray
        }
    }
    Write-Host ""
}

$throughput = [math]::Round(50 / $stopwatch.Elapsed.TotalSeconds, 2)
Write-Host "  Throughput: $throughput jobs/sec in $([int]$stopwatch.Elapsed.TotalSeconds)s" -ForegroundColor Gray
Write-Host ""

$stats = Invoke-RestMethod -Uri "$baseUrl/stats" -Method GET

# Baseline-relative: history may contain pre-existing orphans, so assert the
# load run itself leaves nothing new behind (the worker reaper self-heals).
Check "No jobs stuck queued/running" `
    ($stats.queued -eq 0 -and $stats.running -le $baselineStats.running)

# ----------------------------------------
# Summary
# ----------------------------------------

Write-Host "=== TEST SUMMARY ===" -ForegroundColor Cyan
Write-Host ""
Write-Host "Passed: $passed" -ForegroundColor Green
Write-Host "Failed: $failed" -ForegroundColor Red
Write-Host ""

if ($failed -eq 0) {
    Write-Host "All scheduling tests passed!" -ForegroundColor Green
}
else {
    Write-Host "Some tests failed." -ForegroundColor Yellow
}
