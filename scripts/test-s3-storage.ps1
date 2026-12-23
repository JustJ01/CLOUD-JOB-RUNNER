# Test: Storage backends - threshold offload and retrieval via the app path
#
# Works against EITHER backend without flags: it submits oversized payloads,
# then reads which contract the deployment honored -
#   LOCAL backend: storage keys stay NULL, full text lives inline in Postgres
#   S3 backend:    keys are set, inline columns are NULL, retrieval still
#                  works through GET /jobs/:id/result (proves the S3 round-trip)
# No direct S3 calls are made anywhere in this script; S3 is exercised only
# through the application's storage abstraction. To corroborate object
# existence manually, check the printed keys in the AWS Console.

. "$PSScriptRoot/test-auth.ps1"
$baseUrl = "http://localhost:8000"
$passed = 0
$failed = 0
$script:s3mode = $false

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
            Write-Host "  $Detail" -ForegroundColor Gray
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
        [int]$Timeout = 10,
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

Write-Host "=== STORAGE BACKEND TESTS ===" -ForegroundColor Cyan
Write-Host ""

# ----------------------------------------
# 1. Oversized source (> 32 KiB default threshold)
# ----------------------------------------

$marker1 = "storage-marker-code-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
# Padding must stay a comment so the payload remains valid Python.
$bigCode = ('#' * 40000) + "`nprint('$marker1')`n"

$jobA = Submit-Job "python" $bigCode
$resA = Wait-ForResult $jobA.job_id
$codeKeyA = Invoke-DbScalar "SELECT COALESCE(code_storage_key, '<inline>') FROM jobs WHERE id='$($jobA.job_id)';"
$codeNullA = Invoke-DbScalar "SELECT (code IS NULL) FROM jobs WHERE id='$($jobA.job_id)';"

if ($codeKeyA -ne "<inline>") {
    $script:s3mode = $true
}

Write-Host "Detected backend: $(if ($script:s3mode) { 'S3 (keys set)' } else { 'LOCAL (inline)' })" -ForegroundColor Gray
Write-Host ""

Check "Oversized code completes with correct output" `
    ($resA.status -eq "COMPLETED" -and $resA.stdout -like "*$marker1*")

if ($script:s3mode) {
    Check "Oversized code offloaded (key set, inline NULL)" `
        ($codeNullA -eq "t") `
        "code_storage_key=$codeKeyA - confirm this object in the AWS Console (S3 buckets list)"
}
else {
    Check "Oversized code stays inline on local backend (no key)" `
        ($codeKeyA -eq "<inline>" -and $codeNullA -eq "f")
}

# ----------------------------------------
# 2. Oversized stdout (> 32 KiB) with small code
# ----------------------------------------

$jobB = Submit-Job "python" "print('y' * 40000)"
$resB = Wait-ForResult $jobB.job_id
$outKeyB = Invoke-DbScalar "SELECT COALESCE(stdout_storage_key, '<inline>') FROM jobs WHERE id='$($jobB.job_id)';"
$outNullB = Invoke-DbScalar "SELECT (stdout IS NULL) FROM jobs WHERE id='$($jobB.job_id)';"

Check "Oversized stdout completes in full" `
    ($resB.status -eq "COMPLETED" -and $resB.stdout.Length -eq 40001)

if ($script:s3mode) {
    Check "Oversized stdout offloaded (key set, inline NULL)" `
        ($outKeyB -ne "<inline>" -and $outNullB -eq "t") `
        "stdout_storage_key=$outKeyB - confirm this object in the AWS Console (S3 buckets list)"
}
else {
    Check "Oversized stdout stays inline on local backend (no key)" `
        ($outKeyB -eq "<inline>" -and $outNullB -eq "f")
}

# ----------------------------------------
# 3. Small payloads never offload, on either backend
# ----------------------------------------

$jobC = Submit-Job "python" 'print("small")'
$resC = Wait-ForResult $jobC.job_id
$codeKeyC = Invoke-DbScalar "SELECT COALESCE(code_storage_key, '<inline>') FROM jobs WHERE id='$($jobC.job_id)';"
$outKeyC = Invoke-DbScalar "SELECT COALESCE(stdout_storage_key, '<inline>') FROM jobs WHERE id='$($jobC.job_id)';"

Check "Small payloads stay inline on any backend" `
    ($resC.status -eq "COMPLETED" -and $resC.stdout -like "*small*" `
     -and $codeKeyC -eq "<inline>" -and $outKeyC -eq "<inline>")

# ----------------------------------------
# Summary
# ----------------------------------------

Write-Host "=== TEST SUMMARY ===" -ForegroundColor Cyan
Write-Host ""
Write-Host "Backend under test: $(if ($script:s3mode) { 'S3' } else { 'LOCAL' })" -ForegroundColor Gray
Write-Host "Passed: $passed" -ForegroundColor Green
Write-Host "Failed: $failed" -ForegroundColor Red
Write-Host ""

if ($failed -eq 0) {
    Write-Host "All storage tests passed!" -ForegroundColor Green
}
else {
    Write-Host "Some tests failed." -ForegroundColor Yellow
}
