"""Verify telemetry and signed delivery with the optional lab overlays."""
from integration import dc, submit, wait, call, KEYS, ROOT
from urllib.request import urlopen
import json
import time
import os

assert os.environ["COMPOSE_PROJECT_NAME"] == "cjr-lab"


def get(url):
    with urlopen("http://127.0.0.1:" + url, timeout=4) as r:
        return json.load(r)


KEYS.update(dict(line.split("=",1) for line in (ROOT/".local/lab-keys").read_text().splitlines()))
id = submit("print('telemetry')", key=KEYS["labhook"])
assert wait(id, key=KEYS["labhook"])["status"] == "COMPLETED"
trace = id.replace("-", "")
for i in range(25):
    try:
        time.sleep(1)
        result = get("16686/api/traces/" + trace)["data"][0]
        spans = {s["operationName"]: s for s in result["spans"]}
        assert spans["execute job"]["references"][0]["spanID"] == spans["POST /jobs"]["spanID"]
        metrics = {}
        for metric in ("queue_wait_p95_seconds", "execution_p95_seconds", "dlq_depth", "outbox_lag_seconds"):
            metrics[metric] = float(get("9090/api/v1/query?query=cjr_"+metric)["data"]["result"][0]["value"][1])
        assert metrics["execution_p95_seconds"] > 0
        dashboard = get("3000/api/dashboards/uid/cjr")["dashboard"]
        assert len(dashboard["panels"]) == 8
        assert "Verified signed retry " + id in dc("logs","hook-test")
        proof=dict(job_id=id,trace_id=trace,spans=list(spans),metrics=metrics,panels=len(dashboard["panels"]),signed_retry=True)
        (ROOT/"benchmarks").mkdir(exist_ok=True)
        (ROOT/"benchmarks/telemetry.json").write_text(json.dumps(proof,indent=2))
        print(proof)
        break
    except Exception:
        if i==24:
            raise
