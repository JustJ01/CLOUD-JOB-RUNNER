"""Crash an idle cjr-lab worker on every attempt of one judged job."""
import os
import subprocess
import time

from integration import call, dc, submit


def judges(all_states=False):
    args = ["docker", "ps", "-aq" if all_states else "-q", "--filter", "label=cjr.judge=1"]
    return set(subprocess.check_output(args, text=True).split())


def until(check, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(0.5)
    raise TimeoutError("Timed out waiting for a worker transition")


if __name__ == "__main__":
    if os.getenv("COMPOSE_PROJECT_NAME") != "cjr-lab" or os.getenv("COMPOSE_FILE") != "docker-compose.yml":
        raise SystemExit("Use only an idle cjr-lab Compose stack")
    if len(dc("ps", "-q", "worker").split()) != 1 or judges():
        raise SystemExit("Expected one idle lab worker")
    baseline = judges(True)
    job = submit("import time; time.sleep(8)", timeout=10, tests=[dict(stdin="", expected="")])
    seen = set()
    for retry in range(3):
        def running():
            state = call("/jobs/" + job)
            if state["status"] == "RUNNING" and state["retry_count"] == retry:
                return judges() - seen - baseline
        seen.update(until(running, 100))
        print("Interrupting attempt", retry + 1, flush=True)
        try:
            dc("kill", "-s", "SIGKILL", "worker")
        finally:
            dc("start", "worker")
    until(lambda: call("/jobs/" + job)["status"] == "FAILED", 100)
    row = call("/jobs/" + job)
    assert row["retry_count"] == 2 and row["dlq_at"] and job in str(call("/dlq"))
    print("PASS three interrupted attempts exhausted the two retries and reached the DLQ", flush=True)
    until(lambda: not (judges(True) & seen), 100)
    print("PASS all interrupted judge containers removed", flush=True)
