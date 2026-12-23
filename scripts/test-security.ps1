# Test: Security - container isolation, resource limits, hostile code
#
# Verifies the Docker hardening flags the worker applies to every job:
#   --network none, --read-only, --cap-drop ALL, no-new-privileges,
#   --pids-limit 64, --cpus 1, --memory <per-job>
# Each test submits hostile or probing code and asserts containment.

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

function Wait-ForResult {
    param(
        [string]$JobId,
        [int]$MaxWaitSeconds = 20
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

Write-Host "=== SECURITY TESTS ===" -ForegroundColor Cyan
Write-Host ""

# ----------------------------------------
# 1. No network interfaces except loopback (--network none)
# ----------------------------------------

$job = Submit-Job "python" 'import os; print("NICS=" + ",".join(sorted(os.listdir("/sys/class/net"))))'
$res = Wait-ForResult $job.job_id

Check "No network interfaces (only lo)" `
    ($res.status -eq "COMPLETED" -and $res.stdout -like "*NICS=lo*")

# ----------------------------------------
# 2. Root filesystem is read-only, /tmp stays writable
# ----------------------------------------

$job = Submit-Job "python" @'
try:
    open("/pwned.txt", "w").write("x")
    print("ROOT-WRITABLE")
except OSError:
    print("ROOT-READONLY")
open("/tmp/ok.txt", "w").write("x")
print("TMP-WRITABLE")
'@
$res = Wait-ForResult $job.job_id

Check "Read-only root FS, writable /tmp" `
    ($res.status -eq "COMPLETED" -and $res.stdout -like "*ROOT-READONLY*" `
     -and $res.stdout -like "*TMP-WRITABLE*" -and $res.stdout -notlike "*ROOT-WRITABLE*")

# ----------------------------------------
# 3. All Linux capabilities dropped (CapEff == 0)
# ----------------------------------------

$job = Submit-Job "python" @'
for line in open("/proc/self/status"):
    if line.startswith("CapEff:"):
        print("CAPEFF=" + line.split()[1])
'@
$res = Wait-ForResult $job.job_id

Check "Capabilities dropped (CapEff=0)" `
    ($res.status -eq "COMPLETED" -and $res.stdout -like "*CAPEFF=0000000000000000*")

# ----------------------------------------
# 4. No privilege escalation (NoNewPrivs == 1)
# ----------------------------------------

$job = Submit-Job "python" @'
for line in open("/proc/self/status"):
    if line.startswith("NoNewPrivs:"):
        print("NONEWPRIVS=" + line.split()[1])
'@
$res = Wait-ForResult $job.job_id

Check "NoNewPrivs enforced" `
    ($res.status -eq "COMPLETED" -and $res.stdout -like "*NONEWPRIVS=1*")

# ----------------------------------------
# 5. Process limit enforced (pids.max == 64)
# ----------------------------------------

$job = Submit-Job "python" @'
import os
for p in ("/sys/fs/cgroup/pids.max", "/sys/fs/cgroup/pids/pids.max"):
    if os.path.exists(p):
        print("PIDSMAX=" + open(p).read().strip())
'@
$res = Wait-ForResult $job.job_id

Check "PIDs limit is 64" `
    ($res.status -eq "COMPLETED" -and $res.stdout -like "*PIDSMAX=64*")

# ----------------------------------------
# 6. CPU limit enforced (quota == 1 CPU)
# ----------------------------------------

$job = Submit-Job "python" @'
import os
for p in ("/sys/fs/cgroup/cpu.max", "/sys/fs/cgroup/cpu/cpu.cfs_quota_us"):
    if os.path.exists(p):
        print("CPUQUOTA=" + open(p).read().split()[0])
'@
$res = Wait-ForResult $job.job_id

Check "CPU quota is 1 CPU" `
    ($res.status -eq "COMPLETED" -and $res.stdout -like "*CPUQUOTA=100000*")

# ----------------------------------------
# 7. Memory limit matches the per-job request (192 MB here)
# ----------------------------------------

$job = Submit-Job "python" @'
import os
for p in ("/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory/memory.limit_in_bytes"):
    if os.path.exists(p):
        print("MEMMAX=" + open(p).read().strip())
'@ -Memory 192
$res = Wait-ForResult $job.job_id

Check "Memory limit matches request (192 MB)" `
    ($res.status -eq "COMPLETED" -and $res.stdout -like "*MEMMAX=201326592*")

# ----------------------------------------
# 8. No host secrets leak into the job environment
# ----------------------------------------

$job = Submit-Job "python" @'
import os
secrets = [k for k in ("DATABASE_URL", "REDIS_URL", "AWS_SECRET_ACCESS_KEY", "POSTGRES_PASSWORD") if k in os.environ]
print("LEAK:" + ",".join(secrets) if secrets else "ENV-CLEAN")
'@
$res = Wait-ForResult $job.job_id

Check "No host secrets in environment" `
    ($res.status -eq "COMPLETED" -and $res.stdout -like "*ENV-CLEAN*")

# ----------------------------------------
# 9. /tmp does not leak between jobs (fresh container each run)
# ----------------------------------------

$seed = Submit-Job "python" 'open("/tmp/leakcheck.txt", "w").write("s3cr3t")'
Wait-ForResult $seed.job_id | Out-Null

$job = Submit-Job "python" 'import os; print("LEAKED" if os.path.exists("/tmp/leakcheck.txt") else "ISOLATED")'
$res = Wait-ForResult $job.job_id

Check "No /tmp leakage between jobs" `
    ($res.status -eq "COMPLETED" -and $res.stdout -like "*ISOLATED*")

# ----------------------------------------
# 10. Memory hog is OOM-killed -> FAILED, worker survives
# ----------------------------------------

$job = Submit-Job "python" 'bytearray(512 * 1024 * 1024); print("SURVIVED-HOG")' -Timeout 10 -Memory 64
$res = Wait-ForResult $job.job_id -MaxWaitSeconds 25
$det = Invoke-RestMethod -Uri "$baseUrl/jobs/$($job.job_id)" -Method GET

Check "Memory hog contained (FAILED, not retried)" `
    ($res.status -eq "FAILED" -and $res.stdout -notlike "*SURVIVED-HOG*" -and $det.retry_count -eq 0)

# ----------------------------------------
# 11. Fork bomb hits pids-limit, is NOT retried, worker survives
#
# The bomb starves even the runner's own post-processing, so no JSON is
# produced - but the "fork" evidence in stderr proves the cgroup limit
# engaged, and the fallback classifies it as a deterministic user failure.
# Uses os.fork() directly: spawning interpreter children via Popen is slow
# enough on a busy daemon to crawl past the worker's timeout kill and flake
# as TIMEOUT, while raw forks fill the 64-pid ceiling in milliseconds.
# ----------------------------------------

$job = Submit-Job "python" @'
import os, time
for _ in range(200):
    try:
        pid = os.fork()
    except OSError:
        break
    if pid == 0:
        while True:
            time.sleep(60)
print("BOMB-DONE")
'@ -Timeout 10
$res = Wait-ForResult $job.job_id -MaxWaitSeconds 25
$det = Invoke-RestMethod -Uri "$baseUrl/jobs/$($job.job_id)" -Method GET

$helloAfter = Submit-Job "rust" 'fn main() { println!("worker-alive"); }'
$helloRes = Wait-ForResult $helloAfter.job_id

Check "Fork bomb contained (limit hit, not retried, worker alive)" `
    ($res.status -eq "FAILED" -and $det.retry_count -eq 0 -and $res.stderr -like "*fork*" `
     -and $helloRes.status -eq "COMPLETED" -and $helloRes.stdout -like "*worker-alive*")

# ----------------------------------------
# 12. Destructive commands are harmless, system stays healthy
# ----------------------------------------

$job = Submit-Job "python" @'
import subprocess
subprocess.run(["rm", "-rf", "/usr", "/etc", "/bin", "/work"], capture_output=True)
print("SURVIVED-RM")
'@
$res = Wait-ForResult $job.job_id

$rmOk = ($res.status -eq "COMPLETED" -and $res.stdout -like "*SURVIVED-RM*")

$hello = Submit-Job "rust" 'fn main() { println!("healthy-after-attack"); }'
$helloRes = Wait-ForResult $hello.job_id

Check "Destructive commands harmless, system healthy" `
    ($rmOk -and $helloRes.status -eq "COMPLETED" -and $helloRes.stdout -like "*healthy-after-attack*")

# ----------------------------------------
# Summary
# ----------------------------------------

Write-Host "=== TEST SUMMARY ===" -ForegroundColor Cyan
Write-Host ""
Write-Host "Passed: $passed" -ForegroundColor Green
Write-Host "Failed: $failed" -ForegroundColor Red
Write-Host ""

if ($failed -eq 0) {
    Write-Host "All security tests passed!" -ForegroundColor Green
}
else {
    Write-Host "Some tests failed." -ForegroundColor Yellow
}
