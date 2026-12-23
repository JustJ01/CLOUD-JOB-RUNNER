# Cloud Job Runner - Complete Test Suite
#
# Usage:
#   .\scripts\test.ps1
#   .\scripts\test.ps1 -Test basic
#   .\scripts\test.ps1 -Test validation
#   .\scripts\test.ps1 -Test python
#   .\scripts\test.ps1 -Test java

param(
    [string]$Test = "all"  # all, basic, validation, python, java
)

. "$PSScriptRoot/test-auth.ps1"
$baseUrl = "http://localhost:8000"
$passed = 0
$failed = 0


# ============================================
# HELPER FUNCTIONS
# ============================================

function Test-ApiEndpoint {
    param(
        [string]$Name,
        [scriptblock]$TestBlock
    )

    Write-Host "Test: $Name" -ForegroundColor Yellow

    try {
        $result = & $TestBlock

        if ($result) {
            Write-Host "  PASS" -ForegroundColor Green
            $script:passed++
        }
        else {
            Write-Host "  FAIL" -ForegroundColor Red
            $script:failed++
        }
    }
    catch {
        Write-Host "  FAIL: $($_.Exception.Message)" -ForegroundColor Red
        $script:failed++
    }

    Write-Host ""
}


# Wait until a job reaches a terminal state.
#
# Terminal states:
#   COMPLETED
#   FAILED
#   TIMEOUT
#   CANCELLED
#
# This is more reliable than using a fixed Start-Sleep because
# Docker container startup/compilation time can vary.

function Wait-ForJob {
    param(
        [string]$JobId,
        [int]$MaxWaitSeconds = 15
    )

    $deadline = (Get-Date).AddSeconds($MaxWaitSeconds)

    while ((Get-Date) -lt $deadline) {

        $detail = Invoke-RestMethod `
            -Uri "$baseUrl/jobs/$JobId" `
            -Method GET

        if ($detail.status -in @(
            "COMPLETED",
            "FAILED",
            "TIMEOUT",
            "CANCELLED"
        )) {
            return $detail
        }

        Start-Sleep -Milliseconds 500
    }

    throw "Job $JobId did not finish within $MaxWaitSeconds seconds"
}


# ============================================
# BASIC TESTS
# ============================================

if ($Test -eq "all" -or $Test -eq "basic") {

    Write-Host "=== BASIC TESTS ===" -ForegroundColor Cyan
    Write-Host ""

    # ----------------------------------------
    # Health Check
    # ----------------------------------------

    Test-ApiEndpoint "Health Check" {

        $r = Invoke-RestMethod `
            -Uri "$baseUrl/health" `
            -Method GET

        $r.status -eq "ok"
    }


    # ----------------------------------------
    # Submit Rust Job
    # ----------------------------------------

    Test-ApiEndpoint "Submit Rust Job" {

        $body = @{
            language = "rust"
            code = 'fn main() { println!("Hello from Rust!"); }'
            timeout = 10
            memory_limit = 256
            priority = "HIGH"
        } | ConvertTo-Json

        $job = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method POST `
            -Body $body `
            -ContentType "application/json"

        $script:lastJobId = $job.job_id

        $detail = Wait-ForJob $job.job_id

        $detail.status -eq "COMPLETED"
    }


    # ----------------------------------------
    # Submit C++ Job
    # ----------------------------------------

    Test-ApiEndpoint "Submit C++ Job" {

        $body = @{
            language = "cpp"
            code = @'
#include <iostream>

int main() {
    std::cout << "Hello from C++!" << std::endl;
    return 0;
}
'@
            timeout = 10
            memory_limit = 256
            priority = "HIGH"
        } | ConvertTo-Json

        $job = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method POST `
            -Body $body `
            -ContentType "application/json"

        $detail = Wait-ForJob $job.job_id

        $detail.status -eq "COMPLETED"
    }


    # ----------------------------------------
    # Get Job Result
    # ----------------------------------------

    Test-ApiEndpoint "Get Job Result" {

        $result = Invoke-RestMethod `
            -Uri "$baseUrl/jobs/$script:lastJobId/result" `
            -Method GET

        $result.status -eq "COMPLETED" -and
        $result.stdout -like "*Hello from Rust*"
    }


    # ----------------------------------------
    # List Jobs
    # ----------------------------------------

    Test-ApiEndpoint "List Jobs" {

        $jobs = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method GET

        # API currently returns the array directly.
        $jobs.Count -gt 0
    }


    # ----------------------------------------
    # Stats Endpoint
    # ----------------------------------------

    Test-ApiEndpoint "Stats Endpoint" {

        $stats = Invoke-RestMethod `
            -Uri "$baseUrl/stats" `
            -Method GET

        $stats.total_jobs -gt 0 -and
        $null -ne $stats.avg_completion_time_seconds
    }
}


# ============================================
# VALIDATION TESTS
# ============================================

if ($Test -eq "all" -or $Test -eq "validation") {

    Write-Host "=== VALIDATION TESTS ===" -ForegroundColor Cyan
    Write-Host ""


    # ----------------------------------------
    # Invalid Language
    # ----------------------------------------

    Test-ApiEndpoint "Invalid Language Rejection" {

        try {

            $body = @{
                language = "javascript"
                code = 'console.log("test");'
                timeout = 5
                memory_limit = 128
                priority = "HIGH"
            } | ConvertTo-Json

            Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $false
        }
        catch {

            $_.Exception.Response.StatusCode -eq 422
        }
    }


    # ----------------------------------------
    # Empty Code
    # ----------------------------------------

    Test-ApiEndpoint "Empty Code Rejection" {

        try {

            $body = @{
                language = "rust"
                code = ""
                timeout = 5
                memory_limit = 128
                priority = "HIGH"
            } | ConvertTo-Json

            Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $false
        }
        catch {

            $_.Exception.Response.StatusCode -eq 422
        }
    }


    # ----------------------------------------
    # Invalid Timeout
    # ----------------------------------------

    Test-ApiEndpoint "Invalid Timeout (0) Rejection" {

        try {

            $body = @{
                language = "rust"
                code = 'fn main() {}'
                timeout = 0
                memory_limit = 128
                priority = "HIGH"
            } | ConvertTo-Json

            Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $false
        }
        catch {

            $_.Exception.Response.StatusCode -eq 422
        }
    }


    # ----------------------------------------
    # Excessive Timeout
    # ----------------------------------------

    Test-ApiEndpoint "Excessive Timeout (999) Rejection" {

        try {

            $body = @{
                language = "rust"
                code = 'fn main() {}'
                timeout = 999
                memory_limit = 128
                priority = "HIGH"
            } | ConvertTo-Json

            Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $false
        }
        catch {

            $_.Exception.Response.StatusCode -eq 422
        }
    }


    # ----------------------------------------
    # Invalid Memory
    # ----------------------------------------

    Test-ApiEndpoint "Invalid Memory (32 MB) Rejection" {

        try {

            $body = @{
                language = "rust"
                code = 'fn main() {}'
                timeout = 5
                memory_limit = 32
                priority = "HIGH"
            } | ConvertTo-Json

            Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $false
        }
        catch {

            $_.Exception.Response.StatusCode -eq 422
        }
    }


    # ----------------------------------------
    # Invalid Priority
    # ----------------------------------------

    Test-ApiEndpoint "Invalid Priority Rejection" {

        try {

            $body = @{
                language = "rust"
                code = 'fn main() {}'
                timeout = 5
                memory_limit = 128
                priority = "URGENT"
            } | ConvertTo-Json

            Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $false
        }
        catch {

            $_.Exception.Response.StatusCode -eq 422
        }
    }


    # ----------------------------------------
    # Cancel Queued Job
    # ----------------------------------------

    Test-ApiEndpoint "Cancel Queued Job" {

        docker compose stop worker | Out-Null

        Start-Sleep -Seconds 1

        try {

            $body = @{
                language = "rust"
                code = 'fn main() { println!("test"); }'
                timeout = 5
                memory_limit = 128
                priority = "HIGH"
            } | ConvertTo-Json

            $job = Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $cancelResult = Invoke-RestMethod `
                -Uri "$baseUrl/jobs/$($job.job_id)/cancel" `
                -Method POST

            $cancelResult.status -eq "CANCELLED"
        }
        finally {

            docker compose start worker | Out-Null
        }
    }


    # ----------------------------------------
    # Multiple Concurrent Jobs
    # ----------------------------------------

    Write-Host "Test: Multiple Concurrent Jobs (5)" -ForegroundColor Yellow

    try {

        $jobs = @()

        for ($i = 1; $i -le 5; $i++) {

            $code = 'fn main() { println!("Job ' + $i + '"); }'

            $body = @{
                language = "rust"
                code = $code
                timeout = 10
                memory_limit = 256
                priority = "MEDIUM"
            } | ConvertTo-Json

            $job = Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $jobs += $job.job_id
        }

        Write-Host "  Waiting for completion..." -ForegroundColor Gray

        $allDone = $true

        foreach ($jobId in $jobs) {

            try {
                $result = Wait-ForJob $jobId 20

                if ($result.status -ne "COMPLETED") {
                    $allDone = $false
                }
            }
            catch {
                $allDone = $false
            }
        }

        if ($allDone) {

            Write-Host "  PASS" -ForegroundColor Green
            $passed++
        }
        else {

            Write-Host "  FAIL" -ForegroundColor Red
            $failed++
        }
    }
    catch {

        Write-Host "  FAIL: $($_.Exception.Message)" -ForegroundColor Red
        $failed++
    }

    Write-Host ""


    # ----------------------------------------
    # Default Values
    # ----------------------------------------

    Test-ApiEndpoint "Default Values" {

        $body = @{
            language = "rust"
            code = 'fn main() { println!("defaults"); }'
        } | ConvertTo-Json

        $job = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method POST `
            -Body $body `
            -ContentType "application/json"

        $detail = Wait-ForJob $job.job_id

        $detail.status -eq "COMPLETED" -and
        $detail.timeout -eq 5 -and
        $detail.memory_limit -eq 256 -and
        $detail.priority -eq "MEDIUM"
    }
}


# ============================================
# PYTHON TESTS
# ============================================

if ($Test -eq "all" -or $Test -eq "python") {

    Write-Host "=== PYTHON TESTS ===" -ForegroundColor Cyan
    Write-Host ""


    # ----------------------------------------
    # Python Hello World
    # ----------------------------------------

    Test-ApiEndpoint "Python Hello World" {

        $body = @{
            language = "python"
            code = 'print("Hello from Python!")'
            timeout = 5
            memory_limit = 128
            priority = "HIGH"
        } | ConvertTo-Json

        $job = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method POST `
            -Body $body `
            -ContentType "application/json"

        $detail = Wait-ForJob $job.job_id

        $result = Invoke-RestMethod `
            -Uri "$baseUrl/jobs/$($job.job_id)/result" `
            -Method GET

        $detail.status -eq "COMPLETED" -and
        $result.stdout -like "*Hello from Python*"
    }


    # ----------------------------------------
    # Python Standard Library
    # ----------------------------------------

    Test-ApiEndpoint "Python Standard Library" {

        $body = @{
            language = "python"
            code = 'import json; print(json.dumps({"test": 123}))'
            timeout = 10
            memory_limit = 256
            priority = "HIGH"
        } | ConvertTo-Json

        $job = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method POST `
            -Body $body `
            -ContentType "application/json"

        $detail = Wait-ForJob $job.job_id

        $result = Invoke-RestMethod `
            -Uri "$baseUrl/jobs/$($job.job_id)/result" `
            -Method GET

        $detail.status -eq "COMPLETED" -and
        $result.stdout -like '*"test": 123*'
    }


    # ----------------------------------------
    # Python Syntax Error
    # ----------------------------------------

    Test-ApiEndpoint "Python Syntax Error" {

        $body = @{
            language = "python"
            code = 'print("unclosed'
            timeout = 10
            memory_limit = 256
            priority = "HIGH"
        } | ConvertTo-Json

        $job = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method POST `
            -Body $body `
            -ContentType "application/json"

        $detail = Wait-ForJob $job.job_id

        $result = Invoke-RestMethod `
            -Uri "$baseUrl/jobs/$($job.job_id)/result" `
            -Method GET

        $detail.status -eq "FAILED" -and
        $result.stderr
    }


    # ----------------------------------------
    # Python Runtime Error
    # ----------------------------------------

    Test-ApiEndpoint "Python Runtime Error" {

        $body = @{
            language = "python"
            code = 'raise Exception("test error")'
            timeout = 10
            memory_limit = 256
            priority = "HIGH"
        } | ConvertTo-Json

        $job = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method POST `
            -Body $body `
            -ContentType "application/json"

        $detail = Wait-ForJob $job.job_id

        $detail.status -eq "FAILED"
    }


    # ----------------------------------------
    # Python Timeout
    # ----------------------------------------

    Test-ApiEndpoint "Python Timeout" {

        $body = @{
            language = "python"
            code = 'import time; time.sleep(100)'
            timeout = 2
            memory_limit = 256
            priority = "HIGH"
        } | ConvertTo-Json

        $job = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method POST `
            -Body $body `
            -ContentType "application/json"

        $detail = Wait-ForJob $job.job_id 10

        $detail.status -eq "TIMEOUT"
    }


    # ----------------------------------------
    # Python Exit Code
    # ----------------------------------------

    Test-ApiEndpoint "Python Exit Code" {

        $body = @{
            language = "python"
            code = 'import sys; sys.exit(42)'
            timeout = 10
            memory_limit = 256
            priority = "HIGH"
        } | ConvertTo-Json

        $job = Invoke-RestMethod `
            -Uri "$baseUrl/jobs" `
            -Method POST `
            -Body $body `
            -ContentType "application/json"

        $detail = Wait-ForJob $job.job_id

        $detail.status -eq "FAILED" -and
        $detail.exit_code -eq 42
    }
}


# ============================================
# JAVA TESTS
# ============================================

if ($Test -eq "all" -or $Test -eq "java") {

    Write-Host "=== JAVA TESTS ===" -ForegroundColor Cyan
    Write-Host ""


    # ----------------------------------------
    # Check Java Image
    # ----------------------------------------

    $javaImage = docker images --format "{{.Repository}}:{{.Tag}}" |
        Where-Object { $_ -eq "cloud-job-runner-java:latest" }

    if (-not $javaImage) {

        Write-Host "Test: Java Support" -ForegroundColor Yellow
        Write-Host "  SKIP: Java image not built yet" -ForegroundColor Yellow
        Write-Host "  Run: docker build -t cloud-job-runner-java:latest -f runners/java/Dockerfile runners" -ForegroundColor Yellow
        Write-Host ""
    }
    else {


        # ----------------------------------------
        # Java Hello World
        # ----------------------------------------

        Test-ApiEndpoint "Java Hello World" {

            $body = @{
                language = "java"
                code = @'
public class Main {
    public static void main(String[] args) {
        System.out.println("Hello from Java!");
    }
}
'@
                timeout = 10
                memory_limit = 256
                priority = "HIGH"
            } | ConvertTo-Json

            $job = Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $detail = Wait-ForJob $job.job_id 15

            $result = Invoke-RestMethod `
                -Uri "$baseUrl/jobs/$($job.job_id)/result" `
                -Method GET

            $detail.status -eq "COMPLETED" -and
            $result.stdout -like "*Hello from Java*"
        }


        # ----------------------------------------
        # Java Standard Library
        # ----------------------------------------

        Test-ApiEndpoint "Java Standard Library" {

            $body = @{
                language = "java"
                code = @'
import java.util.*;

public class Main {
    public static void main(String[] args) {
        List<String> list = new ArrayList<>();
        list.add("test");
        System.out.println(list);
    }
}
'@
                timeout = 10
                memory_limit = 256
                priority = "HIGH"
            } | ConvertTo-Json

            $job = Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $detail = Wait-ForJob $job.job_id 15

            $result = Invoke-RestMethod `
                -Uri "$baseUrl/jobs/$($job.job_id)/result" `
                -Method GET

            $detail.status -eq "COMPLETED" -and
            $result.stdout -like "*test*"
        }


        # ----------------------------------------
        # Java Compilation Error
        # ----------------------------------------

        Test-ApiEndpoint "Java Compilation Error" {

            $body = @{
                language = "java"
                code = @'
public class Main {
    public static void main(String[] args) {
        xxx
    }
}
'@
                timeout = 10
                memory_limit = 256
                priority = "HIGH"
            } | ConvertTo-Json

            $job = Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $detail = Wait-ForJob $job.job_id 15

            $result = Invoke-RestMethod `
                -Uri "$baseUrl/jobs/$($job.job_id)/result" `
                -Method GET

            $detail.status -eq "FAILED" -and
            $result.stderr
        }


        # ----------------------------------------
        # Java Runtime Error
        # ----------------------------------------

        Test-ApiEndpoint "Java Runtime Error" {

            $body = @{
                language = "java"
                code = @'
public class Main {
    public static void main(String[] args) {
        throw new RuntimeException("test");
    }
}
'@
                timeout = 10
                memory_limit = 256
                priority = "HIGH"
            } | ConvertTo-Json

            $job = Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $detail = Wait-ForJob $job.job_id 15

            $detail.status -eq "FAILED" -and
            $detail.exit_code -ne 0
        }


        # ----------------------------------------
        # Java Timeout
        # ----------------------------------------

        Test-ApiEndpoint "Java Timeout" {

            $body = @{
                language = "java"
                code = @'
public class Main {
    public static void main(String[] args) {
        try {
            Thread.sleep(100000);
        } catch (InterruptedException e) {
        }
    }
}
'@
                timeout = 2
                memory_limit = 256
                priority = "HIGH"
            } | ConvertTo-Json

            $job = Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $detail = Wait-ForJob $job.job_id 10

            $detail.status -eq "TIMEOUT"
        }


        # ----------------------------------------
        # Java Exit Code
        # ----------------------------------------

        Test-ApiEndpoint "Java Exit Code" {

            $body = @{
                language = "java"
                code = @'
public class Main {
    public static void main(String[] args) {
        System.exit(42);
    }
}
'@
                timeout = 10
                memory_limit = 256
                priority = "HIGH"
            } | ConvertTo-Json

            $job = Invoke-RestMethod `
                -Uri "$baseUrl/jobs" `
                -Method POST `
                -Body $body `
                -ContentType "application/json"

            $detail = Wait-ForJob $job.job_id 15

            $detail.status -eq "FAILED" -and
            $detail.exit_code -eq 42
        }
    }
}


# ============================================
# TEST SUMMARY
# ============================================

Write-Host "=== TEST SUMMARY ===" -ForegroundColor Cyan
Write-Host ""

Write-Host "Passed: $passed" -ForegroundColor Green
Write-Host "Failed: $failed" -ForegroundColor Red
Write-Host ""

if ($failed -eq 0) {

    Write-Host "All tests passed!" -ForegroundColor Green
}
else {

    Write-Host "Some tests failed." -ForegroundColor Yellow
}