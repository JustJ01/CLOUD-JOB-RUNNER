"""End-to-end stress lifecycle checks on an idle two-worker cjr-lab."""
import datetime as dt
import json
import os
import subprocess
import time

from integration import ROOT, call, dc, wait


def runners():
    return set(subprocess.check_output(
        ["docker", "ps", "-aq", "--no-trunc", "--filter", "name=^/cjrun-"],
        text=True, timeout=15,
    ).split())


def start(rounds, fast, reference="print(input())"):
    def python(code):
        return {"language": "python", "code": code}
    request = dict(rounds=rounds, seed=1, generator=python("print(input())"),
                   fast=python(fast), reference=python(reference))
    return call("/jobs/stress", request, status=202)["job_id"]


def attempts(job):
    return [r for r in call("/timeline")["attempts"] if r["job_id"] == job]


def wait_for_cleanup(containers):
    deadline = time.monotonic() + 35
    while time.monotonic() < deadline:
        if not (runners() & containers):
            return
        time.sleep(0.5)
    raise AssertionError("Containers remained after the job ended")


def long_run():
    # Even with zero launch overhead, the program waits 72 seconds in total.
    job = start(100, "import time; time.sleep(0.72); print(input())")
    result = wait(job, seconds=215)
    row = call("/jobs/" + job)
    elapsed = (dt.datetime.fromisoformat(row["completed_at"].replace("Z", "+00:00")) -
               dt.datetime.fromisoformat(row["started_at"].replace("Z", "+00:00"))).total_seconds()
    assert result["status"] == "COMPLETED" and result["stress_report"] == {"checked": 100, "hit": None}
    count = len(attempts(job))
    assert elapsed > 60 and count == 1 and row["retry_count"] == 0
    return dict(seconds=round(elapsed, 3), checked=100, attempts=count, retries=row["retry_count"])


def cancel():
    baseline = runners()
    job = start(100, "import time; time.sleep(0.25); print(input())")
    deadline = time.monotonic() + 100
    active = set()
    while time.monotonic() < deadline:
        result = call("/jobs/" + job + "/result", status=202)
        assert result["status"] in ("QUEUED", "RUNNING")
        if result["stress_checked"] >= 5 and not active:
            active = runners() - baseline
        if result["stress_checked"] >= 50:
            break
        time.sleep(0.1)
    assert len(active) == 3 and result["stress_checked"] == 50
    call("/jobs/" + job + "/cancel", {})
    assert wait(job)["status"] == "CANCELLED"
    wait_for_cleanup(active)
    assert not runners() - baseline
    return dict(cancelled_after=result["stress_checked"], rounds=100, active_before=3,
                remaining_after=0, status="CANCELLED")


def reuse():
    # Probe the scratch filesystem and a normal child in the same role.
    probe = """import pathlib, subprocess, sys, time
i = int(input())
p = pathlib.Path('/tmp/cjr-probe')
child = pathlib.Path('/tmp/cjr-child')
if i == 1:
    p.write_text('round 1')
    subprocess.Popen([sys.executable, '-c',
        "import time,pathlib;time.sleep(.3);pathlib.Path('/tmp/cjr-child').touch()"])
    print('clean')
else:
    time.sleep(.7)
    print('file' if p.exists() else 'clean', 'child' if child.exists() else 'gone')
"""
    result = wait(start(2, probe, "print('clean' if int(input()) == 1 else 'clean gone')"), seconds=90)
    assert result["status"] == "COMPLETED"
    report = result["stress_report"]
    assert report["checked"] == 2
    observed = report["original"]["fast"].strip() if report["hit"] else "clean gone"
    assert observed in ("clean gone", "file gone", "file child", "clean child")
    # A new stress job must never inherit that scratch state.
    fresh = wait(start(1, "from pathlib import Path\nassert not Path('/tmp/cjr-probe').exists()\nprint(input())"))
    assert fresh["status"] == "COMPLETED" and not fresh["stress_report"]["hit"]
    return dict(file_visible="file" in observed, background_marker_visible="child" in observed,
                file_visible_in_new_job=False)


if __name__ == "__main__":
    if os.getenv("COMPOSE_PROJECT_NAME") != "cjr-lab" or os.getenv("COMPOSE_FILE") != "docker-compose.yml":
        raise SystemExit("Run on an isolated cjr-lab project")
    assert len(dc("ps", "-q", "--status", "running", "worker").splitlines()) == 2
    for i in (1, 2):
        assert dc("exec", "-T", "--index", str(i), "worker", "printenv", "REAPER_STALE_SECONDS") == "60"
    evidence = {"workers": 2, "stale_seconds": 60}
    for check in (long_run, cancel, reuse):
        evidence[check.__name__] = check()
        print(check.__name__, evidence[check.__name__], flush=True)
    (ROOT / "benchmarks/stress-lifecycle.json").write_text(
        json.dumps(evidence, indent=2) + "\n", encoding="utf-8", newline="\n")
