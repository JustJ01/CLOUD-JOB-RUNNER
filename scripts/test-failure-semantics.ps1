# Test: Failure Semantics - User vs Infrastructure Failures

. "$PSScriptRoot/test-auth.ps1"
$baseUrl = "http://localhost:8000"

Write-Host "=== FAILURE SEMANTICS TEST ===" -ForegroundColor Cyan
Write-Host ""

$passed = 0
$failed = 0

# Test 1: Compilation Error (User Failure - Should NOT Retry)
Write-Host "Test 1: Compilation Error (User Failure)" -ForegroundColor Yellow
$body = @{
    language = "rust"
    code = 'fn main() { this_is_invalid_rust_code'
    timeout = 5
    memory_limit = 256
    priority = "HIGH"
} | ConvertTo-Json

$job = Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body -ContentType "application/json"
Start-Sleep -Seconds 4

$result = Invoke-RestMethod -Uri "$baseUrl/jobs/$($job.job_id)" -Method GET

if ($result.status -eq "FAILED" -and $result.retry_count -eq 0) {
    Write-Host '   Status: FAILED, retry_count: 0 [pass]' -ForegroundColor Green
    Write-Host '   Correctly NOT retried (user error)' -ForegroundColor Green
    $passed++
} else {
    Write-Host "   FAIL: status=$($result.status), retry_count=$($result.retry_count)" -ForegroundColor Red
    $failed++
}
Write-Host ""

# Test 2: Runtime Error (User Failure - Should NOT Retry)
Write-Host "Test 2: Runtime Error (User Failure)" -ForegroundColor Yellow
$body = @{
    language = "python"
    code = 'print(1/0)  # Runtime error'
    timeout = 5
    memory_limit = 256
    priority = "HIGH"
} | ConvertTo-Json

$job = Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body -ContentType "application/json"
Start-Sleep -Seconds 4

$result = Invoke-RestMethod -Uri "$baseUrl/jobs/$($job.job_id)" -Method GET

if ($result.status -eq "FAILED" -and $result.retry_count -eq 0 -and $result.exit_code -ne 0) {
    Write-Host "   Status: FAILED, retry_count: 0, exit_code: $($result.exit_code) [pass]" -ForegroundColor Green
    Write-Host '   Correctly NOT retried (user error)' -ForegroundColor Green
    $passed++
} else {
    Write-Host "   FAIL: status=$($result.status), retry_count=$($result.retry_count)" -ForegroundColor Red
    $failed++
}
Write-Host ""

# Test 3: User Timeout (Should NOT Retry)
Write-Host "Test 3: User Timeout (Should NOT Retry)" -ForegroundColor Yellow
$body = @{
    language = "python"
    code = 'import time; time.sleep(100)'
    timeout = 2
    memory_limit = 256
    priority = "HIGH"
} | ConvertTo-Json

$job = Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body -ContentType "application/json"
Start-Sleep -Seconds 5

$result = Invoke-RestMethod -Uri "$baseUrl/jobs/$($job.job_id)" -Method GET

if ($result.status -eq "TIMEOUT" -and $result.retry_count -eq 0) {
    Write-Host '   Status: TIMEOUT, retry_count: 0 [pass]' -ForegroundColor Green
    Write-Host '   Correctly NOT retried (user timeout)' -ForegroundColor Green
    $passed++
} else {
    Write-Host "   FAIL: status=$($result.status), retry_count=$($result.retry_count)" -ForegroundColor Red
    $failed++
}
Write-Host ""

# Test 4: Successful Execution (Exit 0)
Write-Host "Test 4: Successful Execution" -ForegroundColor Yellow
$body = @{
    language = "rust"
    code = 'fn main() { println!("Success"); }'
    timeout = 5
    memory_limit = 256
    priority = "HIGH"
} | ConvertTo-Json

$job = Invoke-RestMethod -Uri "$baseUrl/jobs" -Method POST -Body $body -ContentType "application/json"
Start-Sleep -Seconds 4

$result = Invoke-RestMethod -Uri "$baseUrl/jobs/$($job.job_id)" -Method GET

if ($result.status -eq "COMPLETED" -and $result.exit_code -eq 0 -and $result.retry_count -eq 0) {
    Write-Host '   Status: COMPLETED, exit_code: 0, retry_count: 0 [pass]' -ForegroundColor Green
    $passed++
} else {
    Write-Host "   FAIL: status=$($result.status), exit_code=$($result.exit_code)" -ForegroundColor Red
    $failed++
}
Write-Host ""

# Summary
Write-Host "===============================" -ForegroundColor Cyan
Write-Host "Failure Semantics Test Summary" -ForegroundColor Cyan
Write-Host ""
Write-Host "   Passed: $passed" -ForegroundColor Green
Write-Host "   Failed: $failed" -ForegroundColor Red
Write-Host ""

if ($failed -eq 0) {
    Write-Host "All failure semantic tests passed!" -ForegroundColor Green
    Write-Host ""
    Write-Host "Key Behaviors Verified:" -ForegroundColor Cyan
    Write-Host '  pass: Compilation errors are NOT retried (user failure)' -ForegroundColor White
    Write-Host '  pass: Runtime errors are NOT retried (user failure)' -ForegroundColor White
    Write-Host '  pass: User timeouts are NOT retried' -ForegroundColor White
    Write-Host '  pass: Successful jobs complete normally' -ForegroundColor White
} else {
    Write-Host "Some tests failed." -ForegroundColor Yellow
}
Write-Host ""
