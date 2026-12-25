"""Repeated local load trials. Requires Docker Compose, Python 3.10+, psutil and k6."""
import argparse
import datetime as dt
import hashlib
import json
import os
import statistics as st
import subprocess
import time

import psutil

from integration import A, ROOT, call, dc

OUT = ROOT / "benchmarks" / "runs"
N = 300
CONDITIONS = {
    "one": (1, 8, 0, False), "two": (2, 8, 0, False),
    "four": (4, 8, 0, False), "four-vu4": (4, 4, 0, False),
    "cold": (4, 4, .8, False), "warm": (4, 4, .8, True),
}
ORDERS = [
    ["one", "two", "four", "four-vu4", "cold", "warm"],
    ["two", "four-vu4", "four", "one", "warm", "cold"],
    ["four", "one", "two", "four-vu4", "cold", "warm"],
]


def sql(statement):
    return dc("exec", "-T", "postgres", "psql", "-X", "-U", "jobrunner", "-d", "jobrunner", "-Atc", statement)


# Instrument only the isolated Compose lab. A VM wall-clock adjustment can
# otherwise make even a single worker appear to finish before it starts.
CLOCK_SETUP = """
CREATE TABLE IF NOT EXISTS cjr_lab_ticks(
    job uuid PRIMARY KEY, queued bigint, claimed bigint, done bigint
);
CREATE OR REPLACE FUNCTION cjr_lab_clock() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    tick bigint := (split_part(pg_read_file('/proc/uptime',0,24),' ',1)::numeric * 1000)::bigint;
BEGIN
    IF TG_OP='INSERT' THEN
        INSERT INTO cjr_lab_ticks VALUES(NEW.id,tick,NULL,NULL);
    ELSIF NEW.status='RUNNING' THEN
        UPDATE cjr_lab_ticks SET claimed=tick WHERE job=NEW.id;
    ELSIF NEW.status='COMPLETED' THEN
        UPDATE cjr_lab_ticks SET done=tick WHERE job=NEW.id;
    END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER cjr_lab_sample AFTER INSERT OR UPDATE OF status ON jobs
    FOR EACH ROW EXECUTE FUNCTION cjr_lab_clock();
"""
CLOCK_END = """
DROP TRIGGER IF EXISTS cjr_lab_sample ON jobs;
DROP FUNCTION IF EXISTS cjr_lab_clock();
DROP TABLE IF EXISTS cjr_lab_ticks;
"""


def trend(values):
    return {"med":st.median(values), "p(95)":st.quantiles(values,n=100,method="inclusive")[94],
            "avg":st.mean(values), "max":max(values)}


def stamp():
    return dt.datetime.now(dt.timezone.utc).isoformat()


def cpu(monitor):
    # Linux VM /proc/stat. Exclude guest time, which is already included.
    monitor.stdin.write("tick\n")
    monitor.stdin.flush()
    fields = monitor.stdout.readline().split()
    if not fields or fields[0] != "cpu":
        raise RuntimeError("No CPU sample")
    values = list(map(int, fields[1:9]))
    return sum(values), values[3] + values[4]


def generate(file, vus, pause):
    env = dict(os.environ, CJR_API_KEY=A, CJR_OUTPUT=str(file), CJR_VUS=str(vus),
               CJR_ITERATIONS=str(N), CJR_PAUSE=str(pause))
    cmd = ["docker","compose","exec","-T","postgres","sh","-c","while read tick; do head -1 /proc/stat; done"]
    samples = []
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as monitor:
        total, idle = cpu(monitor)
        start = time.monotonic()
        with subprocess.Popen(["k6","run","--quiet","--no-usage-report","scripts/load.js"],env=env) as k6:
            proc = psutil.Process(k6.pid)
            # On Windows the Chocolatey entrypoint launches a second k6.exe.
            # Monitor the real load generator, not the waiting shim.
            time.sleep(.2)
            for child in proc.children(recursive=True):
                if child.name().lower() in ("k6.exe","k6"):
                    proc=child
            proc.cpu_percent()
            while k6.poll() is None:
                try:
                    k6.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    pass
                t, i = cpu(monitor)
                if t > total:
                    try:
                        k6_cpu = proc.cpu_percent()
                    except psutil.NoSuchProcess:
                        k6_cpu = None
                    samples.append([round(time.monotonic()-start,3),round(100*(1-(i-idle)/(t-total)),2),k6_cpu])
                total, idle = t, i
            if k6.returncode:
                raise RuntimeError("k6 exited with code "+str(k6.returncode))
    return samples


def measure(name, rep, target):
    from bench import scale
    workers, vus, pause, warm = CONDITIONS[name]
    scale(workers, warm)
    if sql("SELECT count(*) FROM jobs WHERE status IN ('QUEUED','RUNNING')") != "0":
        raise RuntimeError("Lab must be idle")
    sql("TRUNCATE cjr_lab_ticks")
    start = stamp()
    file = ROOT/".tools"/"k6-result.json"
    file.parent.mkdir(exist_ok=True)
    print(stamp(), "START", name, rep, flush=True)
    samples = generate(file, vus, pause)
    data = json.loads(file.read_text())
    rows = sql("""
        SELECT queued-min(queued) OVER (),claimed-min(queued) OVER (),done-min(queued) OVER (),
               dense_rank() OVER (ORDER BY worker_id),retry_count
        FROM cjr_lab_ticks JOIN jobs ON job=id WHERE status='COMPLETED'
        ORDER BY queued,claimed,job""")
    spans = [[int(n) for n in line.split('|')] for line in rows.splitlines()]
    assert data["jobs"] == len(spans) == N and data["http_failure_rate"] == 0
    assert len(set(s[3] for s in spans)) == workers
    assert all(start <= claimed <= done and retries==0 for start,claimed,done,_,retries in spans), "VM clock or retry invalidated the run"
    data["queue_ms"] = trend([s[1]-s[0] for s in spans])
    data["execution_ms"] = trend([s[2]-s[1] for s in spans])
    active = sum(s[2]-s[1] for s in spans)
    window = max(s[2] for s in spans)-min(s[0] for s in spans)
    data.update(condition=name, repetition=rep, started=start, finished=stamp(), workers=workers,
                vus=vus, pause_seconds=pause, warm=warm, cpu_samples=samples, attempts=spans,
                vm_busy_pct=round(st.mean(s[1] for s in samples),2),
                k6_core_pct=round(st.mean(s[2] for s in samples if s[2] is not None),2),
                worker_busy_pct=round(100*active/window/workers,2),
                avg_queued=round(sum(s[1]-s[0] for s in spans)/window,2))
    tmp = target.with_suffix(".tmp")
    tmp.write_text(json.dumps(data,separators=(",",":"))+"\n")
    tmp.replace(target)
    print(stamp(), "PASS", name, rep, data["jobs"], round(data["throughput"],3),
          data["vm_busy_pct"], data["worker_busy_pct"], flush=True)


def summarize():
    result={}
    for name in CONDITIONS:
        files=[OUT/f"{name}-{rep}.json" for rep in range(1,4)]
        if not all(f.is_file() for f in files):
            continue
        runs=[json.loads(p.read_text()) for p in files]
        assert all(r["jobs"]==N and r["condition"]==name and r["repetition"]==i
                   for i,r in enumerate(runs,1))
        fields=["throughput","worker_busy_pct","avg_queued","vm_busy_pct","k6_core_pct","post_poll_p95_ms"]
        result[name]={k:round(st.median(r[k] for r in runs),3) for k in fields}
        for metric in ("execution_ms","total_ms","queue_ms"):
            for stat in ("med","p(95)"):
                result[name][metric+"_"+stat]=round(st.median(r[metric][stat] for r in runs),2)
    (OUT.parent/"medians.json").write_text(json.dumps(result,indent=2)+"\n")
    return result


def main():
    from bench import crash
    parser=argparse.ArgumentParser()
    parser.add_argument("--resume",action="store_true")
    parser.add_argument("--only",choices=[*CONDITIONS,"crash","report"])
    args=parser.parse_args()
    os.chdir(ROOT)
    OUT.mkdir(parents=True,exist_ok=True)
    if args.only=="report":
        print(json.dumps(summarize(),indent=2))
        return
    os.environ.setdefault("GOMAXPROCS","4")
    os.environ.update(COMPOSE_PROJECT_NAME="cjr-lab",COMPOSE_FILE="docker-compose.yml",
                      SUBMISSIONS_PER_MINUTE="1000",REQUESTS_PER_MINUTE="18000",
                      REAPER_STALE_SECONDS="15",MAX_ACTIVE_JOBS="20",PRIORITY_AGING_SECONDS="5",
                      WARM_POOL="0")
    dc("up","-d","--no-build","api","worker")
    time.sleep(4)
    assert call("/health")["status"]=="ok"
    cpus,mem=dc("exec","-T","postgres","sh","-c",
                "grep -c '^processor' /proc/cpuinfo; awk '/^MemTotal/ {print $2}' /proc/meminfo").split()
    revision = hashlib.sha256()
    for directory in ("worker/src", "api/src", "libs", "runners"):
        for source in sorted((ROOT/directory).rglob("*")):
            if source.is_file() and (source.suffix in {".rs", ".c", ".sh"} or source.name == "Dockerfile"):
                revision.update(source.relative_to(ROOT).as_posix().encode()+b"\0")
                revision.update(source.read_bytes().replace(b"\r\n",b"\n"))
    info = {"runner_sources_sha256": revision.hexdigest(), "logical_cpus":int(cpus), "memory_bytes":int(mem)*1024, "go_max_procs": os.environ["GOMAXPROCS"],
            "k6":subprocess.check_output(["k6","version"],text=True).strip(),
            "stage_clock":"Linux /proc/uptime at DB transitions (10 ms)",
            "workload_sha256":hashlib.sha256((ROOT/"scripts/load.js").read_bytes()).hexdigest()}
    meta = OUT.parent/"environment.json"
    if args.resume and any(OUT.glob("*.json")) and meta.exists() and json.loads(meta.read_text())!=info:
        raise RuntimeError("Workload or host configuration changed")
    meta.write_text(json.dumps(info,indent=2)+"\n")
    sql(CLOCK_SETUP)
    try:
        for rep,order in enumerate(ORDERS,1):
            for name in order:
                path=OUT/f"{name}-{rep}.json"
                if args.only and args.only!=name:
                    continue
                if args.resume and path.is_file():
                    continue
                measure(name,rep,path)
                summarize()
        if args.only in (None,"crash"):
            os.environ["WARM_POOL"]="0"
            crash()
    finally:
        sql(CLOCK_END)
        os.environ["WARM_POOL"]="0"
        dc("up","-d","--no-build","--no-deps","--scale","worker=1","worker")

