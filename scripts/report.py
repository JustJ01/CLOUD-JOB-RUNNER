"""Check all 18 local trials and export only anonymous spans to the web console."""
import hashlib
import json
import math
import statistics
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPORT = ROOT / "benchmarks"


def read(relative):
    return json.loads((REPORT / relative).read_text(encoding="utf-8"))


def validate(runs, summary, name):
    for i, trial in enumerate(runs, 1):
        assert trial["condition"] == name and trial["repetition"] == i
        assert trial["http_failure_rate"] == 0
        assert len(trial["attempts"]) == trial["jobs"] == 300
        assert math.isclose(trial["throughput"] * trial["seconds"], 300, abs_tol=0.01)
        assert len(trial["cpu_samples"]) > 10
        assert all(0 <= busy <= 100 for _, busy, _ in trial["cpu_samples"])
        workers = set()
        for queued, start, end, worker, retries in trial["attempts"]:
            assert 0 <= queued <= start <= end and retries == 0
            workers.add(worker)
        assert len(workers) == trial["workers"]
        for idx, metric in enumerate(("queue_ms", "execution_ms")):
            times = [row[idx+1]-row[idx] for row in trial["attempts"]]
            assert statistics.median(times) == trial[metric]["med"]
            assert statistics.quantiles(times,n=100,method="inclusive")[94] == trial[metric]["p(95)"]
    for field, value in summary.items():
        if "_ms_" in field:
            key, sub = field.rsplit("_",1)
            median = round(statistics.median(r[key][sub] for r in runs), 2)
        else:
            median = round(statistics.median(r[field] for r in runs), 3)
        assert value == median, field


def main():
    meta = read("environment.json")
    workload = (ROOT / "scripts/load.js").read_bytes().replace(b"\r\n", b"\n")
    assert meta["workload_sha256"] == hashlib.sha256(workload).hexdigest()
    medians = read("medians.json")
    scales = {}
    for name in ("one","two","four","four-vu4","cold","warm"):
        runs = [read(f"runs/{name}-{i}.json") for i in range(1,4)]
        summary = medians[name]
        validate(runs, summary, name)
        typical = sorted(runs, key=lambda r:r["throughput"])[1]
        print(name, *(round(r["throughput"],3) for r in runs),
              "median", summary["throughput"], "jobs/s")
        if name in ("one","two","four"):
            scales[typical["workers"]] = dict(
                run=typical["repetition"], spans=[row[:4] for row in typical["attempts"]],
                rate=summary["throughput"], cpu=summary["vm_busy_pct"],
                p95=summary["execution_ms_p(95)"])
    recovery = read("recovery.json")
    crash = dict(reclaim=recovery["kill_to_reclaim_seconds"],result=recovery["kill_to_result_seconds"])
    assert 0 < crash["reclaim"] < crash["result"]
    output = ROOT / "web/src/evidence.json"
    output.write_text(json.dumps(dict(scales=scales,crash=crash), separators=(",",":"))+"\n",
                      encoding="utf-8",newline="\n")
    print("Verified 5,400 jobs. Exported three 300-job timelines and recovery offsets.")


if __name__ == "__main__":
    main()
