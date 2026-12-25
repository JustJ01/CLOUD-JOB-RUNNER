"""Run against a dedicated Compose project. No writes to the demo database."""
import datetime as dt
import json
import os
import subprocess
import time

from integration import A, ROOT, call, dc, submit, wait

RESULTS = ROOT / "benchmarks"
RESULTS.mkdir(exist_ok=True)


def scale(workers, warm=False):
    os.environ["WARM_POOL"] = "1" if warm else "0"
    dc("up", "-d", "--no-build", "--no-deps", "--scale", f"worker={workers}", "worker")
    time.sleep(3)
    assert len(dc("ps", "-q", "--status", "running", "worker").splitlines()) == workers
    assert wait(submit("print(1)"))["status"] == "COMPLETED"
    time.sleep(1)


def crash():
    scale(1)
    job = submit("import time; print('in flight',flush=True);time.sleep(4);print('recovered')",timeout=8)
    wait(job, running=True)
    first = call("/jobs/"+job)
    time.sleep(1)
    assert call("/jobs/"+job)["status"]=="RUNNING"
    origin = time.monotonic()
    dc("kill","-s","SIGKILL","worker")
    dc("start","worker")
    deadline=origin+75
    while time.monotonic()<deadline:
        state=call("/jobs/"+job)
        if state["started_at"] and state["started_at"]!=first["started_at"]:
            reclaimed=round(time.monotonic()-origin,3)
            break
        time.sleep(.1)
    else:
        raise TimeoutError("orphan not reclaimed")
    assert "recovered" in wait(job)["stdout"]
    finished = round(time.monotonic()-origin,3)
    attempts = sorted((a for a in call("/timeline")["attempts"] if a["job_id"] == job),
                      key=lambda a: a["attempt"])
    outcomes = [a["status"] for a in attempts]
    assert outcomes == ["RECOVERED", "COMPLETED"] and state["retry_count"] == 1, outcomes
    result=dict(attempts=outcomes, retry_count=state["retry_count"],
                first_started=first["started_at"],second_started=state["started_at"],
                stale_seconds=int(os.environ["REAPER_STALE_SECONDS"]),
                kill_to_reclaim_seconds=reclaimed,kill_to_result_seconds=finished)
    (RESULTS/"recovery.json").write_text(json.dumps(result,indent=2))
    print(result,flush=True)



if __name__=="__main__":
    from study import main
    main()
