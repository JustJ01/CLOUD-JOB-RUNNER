"""Integration checks on an idle, disposable Compose project. No third-party packages."""
import concurrent.futures
import json
import os
import subprocess
import time
import uuid
from pathlib import Path
from urllib import error, request

ROOT = Path(__file__).resolve().parents[1]
BASE = "http://127.0.0.1:8000"
KEYS = dict(line.split("=", 1) for line in (ROOT / ".local/api-keys").read_text().splitlines())
A, B = KEYS["demo"], KEYS["guest"]


def call(path, data=None, key=A, status=200, idem=None):
    headers = {"Content-Type": "application/json"}
    if key:
        headers["X-API-Key"] = key
    if idem:
        headers["Idempotency-Key"] = idem
    req = request.Request(BASE + path, None if data is None else json.dumps(data).encode(), headers)
    try:
        r = request.urlopen(req, timeout=10)
    except error.HTTPError as exc:
        r = exc
    with r:
        text = r.read().decode()
        assert r.status == status, (path, r.status, text[:250])
        if r.headers.get_content_type() == "text/plain" and status >= 400:
            return text
        return json.loads(text)


def submit(code, key=A, **args):
    return call("/jobs", dict(language="python", code=code, **args), key, 202)["job_id"]


def wait(job, running=False, key=A, seconds=45):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        state = call("/jobs/" + job, key=key)["status"]
        if running and state == "RUNNING":
            return
        if not running and state not in ("QUEUED", "RUNNING"):
            return call("/jobs/" + job + "/result", key=key)
        time.sleep(.1)
    raise TimeoutError(job)


def dc(*args):
    return subprocess.check_output(["docker", "compose", *args], cwd=ROOT, text=True).strip()


def check():
    assert os.environ.get("COMPOSE_PROJECT_NAME") in ("cjr-ci", "cjr-lab")
    assert call("/health", key=None)["status"] == "ok"
    assert "/jobs/{id}/events" in call("/openapi.json", key=None)["paths"]
    assert "/jobs/{id}/submission" in call("/openapi.json",key=None)["paths"]
    call("/jobs", key=None, status=401)
    call("/stats", key="bad", status=401)
    call("/jobs?limit=101", status=422)
    before = call("/stats", key=B)["total_jobs"]
    payload = dict(language="python", code="print(input())", stdin="hello\n")
    idem = str(uuid.uuid4())
    def once(_):
        return call("/jobs", payload, A, 202, idem)["job_id"]
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        jobs = list(pool.map(once, range(4)))
    assert len(set(jobs)) == 1
    j = jobs[0]
    call("/jobs", dict(payload, stdin="changed"), A, 409, idem)
    for path, body in [("/jobs/"+j,None),("/jobs/"+j+"/result",None),("/jobs/"+j+"/events",None),
                       ("/jobs/"+j+"/cancel",{}),("/dlq/"+j+"/redrive",{})]:
        call(path, body, B, 404)
    assert j not in str(call("/jobs", key=B))
    assert call("/stats", key=B)["total_jobs"] == before
    assert wait(j)["stdout"] == "hello\n"
    path=f"/jobs/{j}/submission"
    call(path,key=None,status=401)
    call(path,key=B,status=404)
    saved=call(path)
    assert saved==dict(payload,tests=[],priority="MEDIUM",timeout=5,memory_limit=256)
    with request.urlopen(request.Request(BASE+path,headers={"X-API-Key":A})) as resp:
        assert "no-store" in resp.headers["Cache-Control"]
    matches=call(f"/jobs?q={j.upper()}&status=COMPLETED&language=python")
    assert len(matches)==1 and matches[0]["job_id"]==j
    assert not ({"code","stdin","tests","stdout","stderr"} & matches[0].keys())
    assert call(f"/jobs?q={j}",key=B)==[]
    assert call(f"/jobs?q={j}&language=cpp")==[]
    assert call(f"/jobs?q={j}&offset=1")==[]
    assert call("/jobs?q=%25")==[]
    print("PASS private request restore, cache headers and filtered history",flush=True)
    assert any(t["job_id"]==j for t in call("/timeline")["attempts"])
    assert j not in str(call("/timeline",key=B))
    call("/timeline",key=None,status=401)
    other = call("/jobs", payload, B, 202, idem)["job_id"]
    assert other != j and wait(other,key=B)["stdout"] == "hello\n"
    print("PASS isolation, concurrent retries, stdin and OpenAPI", flush=True)
    job=submit("import time\nprint('early',flush=True)\ntime.sleep(6)\nprint('late')", timeout=9)
    with request.urlopen(request.Request(BASE+"/jobs/"+job+"/events",headers={"X-API-Key":A}),timeout=12) as events:
        assert any(b"early" in line for line in events)
        assert call("/jobs/"+job)["status"] == "RUNNING"
        call("/jobs/"+job+"/cancel",{})
    time.sleep(.7)
    assert wait(job)["status"] == "CANCELLED"
    print("PASS stdout before completion and running cancellation", flush=True)
    verdicts = [
        ("print(int(input())*2)",[("2","4"),("7","15")],["Accepted","Wrong Answer"]),
        ("print('ok')",[("","ok")],["Accepted"]),
        ("import time;time.sleep(1.8)",[("","")],["TLE"]),
        ("import sys; print('MemoryError',file=sys.stderr);sys.exit(137)",[("","")],["Runtime Error"]),
        ("x = bytearray(256*1024*1024)",[("","")],["MLE"]),
    ]
    for code,cases,expected in verdicts:
        r=wait(submit(code,tests=[dict(stdin=i,expected=o) for i,o in cases],
                      timeout=1 if expected==["TLE"] else 5, memory_limit=64 if expected==["MLE"] else 256))
        if expected == ["TLE"]:
            assert r["status"]=="TIMEOUT" and 1_000_000 <= r["program_us"] < 1_800_000, r
        if expected in (["MLE"],["Runtime Error"]):
            assert r["oom_killed"] is (expected==["MLE"]), r
        assert r["cases"] == expected and r["verdict"]==expected[-1], r
        job=r["job_id"]
        assert call(f"/jobs/{job}/submission")["tests"]==[dict(stdin=i,expected=o) for i,o in cases]
        assert call(f"/jobs?q={job}&verdict="+expected[-1].replace(" ","%20"))[0]["job_id"]==job
        assert not call(f"/jobs?q={job}&verdict=unknown")
    quick = wait(submit("import time; time.sleep(0.1)",timeout=1))
    assert quick["status"] == "COMPLETED" and 0 < quick["program_us"] < 1_000_000
    isolated = "from pathlib import Path\np=Path('/tmp/marker')\nassert not p.exists()\np.touch()\nprint(input())"
    repeated = wait(submit(isolated,timeout=1,tests=[dict(stdin=k,expected=k) for k in ("a","b")]))
    assert repeated["cases"] == ["Accepted","Accepted"], repeated
    assert call("/jobs?limit=1")[0]!=call("/jobs?limit=1&offset=1")[0]
    print("PASS Accepted, Wrong Answer, TLE, MLE and pagination",flush=True)
    for lang,code in [("cpp",'#include <iostream>\nint main(){int x;std::cin>>x;std::cout<<x+1;}'),
                      ("java",'public class Main {public static void main(String[] args){System.out.print(new java.util.Scanner(System.in).nextInt()+1);}}'),
                      ("rust",'fn main(){let mut s=String::new();std::io::stdin().read_line(&mut s).unwrap();println!("{}",s.trim().parse::<i32>().unwrap()+1);} ')]:
        x=call("/jobs",dict(language=lang,code=code,stdin="41\n",timeout=10,memory_limit=512),A,202)
        out=wait(x["job_id"])
        assert out["stdout"].strip()=="42", out
        assert out["program_us"]>0 and out["peak_kib"]>0 and not out["output_truncated"]
        judged=call("/jobs",dict(language=lang,code=code,timeout=1,memory_limit=512,
            tests=[dict(stdin=str(i),expected=str(i+1)) for i in (9,15)]),A,202)
        result=wait(judged["job_id"],seconds=90)
        assert result["cases"]==["Accepted","Accepted"],result
    print("PASS separate build timer and isolated repeated cases in four languages",flush=True)
    # Use a disposable lab only. Fill the configured limit while one job runs.
    blocker=submit("import time; time.sleep(6)",timeout=9)
    wait(blocker,running=True)
    ids=[submit("print(1)") for _ in range(7)]
    call("/jobs",payload,A,429)
    other=submit("print('separate')",key=B)
    for x in ids+[blocker]:
        call("/jobs/"+x+"/cancel",{})
    assert wait(other,key=B)["status"]=="COMPLETED"
    assert wait(submit("print(5)"))["stdout"]=="5\n"
    # Exercise the same fixed-window Redis key without a noisy request flood.
    minute=int(dc("exec","-T","redis","redis-cli","TIME").splitlines()[0])//60
    bucket=f"cjr:write:guest:{minute}"
    dc("exec","-T","redis","redis-cli","SET",bucket,"999999","EX","60")
    try:
        call("/jobs",payload,B,429)
        assert wait(submit("print(6)"))["stdout"]=="6\n"
    finally:
        dc("exec","-T","redis","redis-cli","DEL",bucket)
    print("PASS quota release and per-user Redis rate limit", flush=True)



def check_aging_and_dlq():
    assert os.environ.get("COMPOSE_PROJECT_NAME") in ("cjr-ci", "cjr-lab")
    # Only mutate jobs created here, using their returned UUIDs.
    blocker = submit("import time; time.sleep(3)", timeout=6)
    wait(blocker, running=True)
    low = submit("print(1)", priority="LOW")
    high = submit("print(2)", priority="HIGH")
    dc("exec", "-T", "redis", "redis-cli", "ZADD", "jobs:age", "1", low)
    assert wait(high)["status"] == "COMPLETED"
    assert call("/jobs/"+low)["started_at"] < call("/jobs/"+high)["started_at"]
    print("PASS aged LOW ahead of new HIGH", flush=True)
    seed = submit("print('redrive')")
    wait(seed)
    sql = "UPDATE jobs SET dlq_at=now(),status='FAILED' WHERE id='"+str(uuid.UUID(seed))+"'"
    dc("exec", "-T", "postgres", "psql", "-U", "jobrunner", "-d", "jobrunner", "-c", sql)
    assert seed in str(call("/jobs?status=DLQ&q="+seed))
    assert seed in str(call("/dlq?limit=1&offset=0"))
    assert seed not in str(call("/dlq", key=B))
    call("/dlq/"+seed+"/redrive", {}, key=B, status=404)
    call("/dlq/"+seed+"/redrive", {}, status=200)
    assert wait(seed)["status"] == "COMPLETED"
    print("PASS owner-only DLQ listing and redrive", flush=True)

def check_arena():
    call("/battles", {"problem":"missing"},status=422)
    for name in ("pairs","climb","random"):
        info=call("/battles",{"problem":name})
        assert info["key"] in ("peak","pairs","climb") and (name=="random" or info["key"]==name)
        assert not ({"tests","hidden_cases","seed"} & info.keys())
    # An attempt that echoes the hidden input must not reveal it on any channel.
    base = "/battles/" + info["id"]
    call(base + "/join", {}, B)
    echo = "import sys\nx=input()\nprint('echo', x, flush=True)\nprint('echo', x, file=sys.stderr)"
    job = call(base + "/submit", dict(language="python",code=echo),status=202)["job_id"]
    with request.urlopen(request.Request(BASE+"/jobs/"+job+"/events",headers={"X-API-Key":A}),timeout=60) as events:
        assert b"echo" not in events.read()
    r = wait(job,seconds=90)
    assert r["verdict"]=="Wrong Answer" and not r["stdout"] and not r["stderr"]
    assert call("/jobs/"+job+"/submission")["tests"] == []
    room = call("/battles", {})
    base = "/battles/" + room["id"]
    code = "a=list(map(int,input().split()))\nprint(max(sum(a[i:j]) for i in range(len(a)) for j in range(i+1,len(a)+1)))"
    request_body = dict(language="python",code=code)
    assert not room["ready"] and room["total"] == 5
    call(base,key=None,status=401)
    call(base,key=B,status=404)
    call(base+"/submit",request_body,status=409)
    assert not call(base+"/join",{})["ready"]
    assert call(base+"/join",{},B)["side"]=="guest"
    assert call(base+"/join",{},B)["side"]=="guest"
    call(base+"/submit",dict(request_body,tests=[]),B,422)

    def send(key):
        return call(base+"/submit",request_body,key,202)["job_id"]

    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        first, second = pool.map(send, [A,B])
    call(base+"/submit",request_body,A,409)
    call("/jobs/"+first+"/submission",key=B,status=404)
    call("/jobs/"+second+"/submission",key=A,status=404)
    assert call("/jobs/"+first+"/submission")["tests"]==[]
    first_result=wait(first,seconds=90)
    assert first_result["verdict"]=="Accepted" and first_result["hidden"]
    assert not first_result["stdout"] and not first_result["stderr"]
    assert first_result["exit_code"] is None and first_result["program_us"] is None
    assert call("/jobs/"+first)["exit_code"] is None
    winner = call(base)["winner"]
    assert wait(second,key=B,seconds=90)["verdict"]=="Accepted"
    state = call(base,key=B)
    assert winner in ("host","guest") and state["winner"] == winner
    for side in ("host","guest"):
        assert state[side]==dict(status="Accepted",passed=5)
    assert first not in str(state) and second not in str(state) and "code" not in state
    call(base+"/submit",request_body,B,409)
    capped=wait(submit("print('a'*66000)"))
    assert capped["output_truncated"] and capped["program_us"]>0 and capped["peak_kib"]>0
    print("PASS concurrent battle, fixed winner, private progress, time, memory and truncation",flush=True)


def check_stress():
    def program(code):
        return dict(language="python",code=code)
    body=dict(generator=program("print(input())"),fast=program("print(int(input())+1)"),
              reference=program("print(1+int(input()))"),seed=22,rounds=200)
    call("/jobs/stress",dict(body,rounds=501),status=422)
    before=call("/stats")["total_jobs"]
    key=str(uuid.uuid4())
    ticket=call("/jobs/stress",body,status=202,idem=key)
    job=ticket["job_id"]
    assert call("/jobs/stress",body,status=202,idem=key)["job_id"]==job
    call("/jobs/stress",body,status=409)
    call("/jobs/"+job+"/result",key=B,status=404)
    result=wait(job,seconds=210)
    assert result["stress_report"]==dict(checked=200,hit=None),result
    assert call("/stats")["total_jobs"]==before+1
    body.update(generator=program("print(-126)"),fast=program("print(abs(int(input())))"),
                reference=program("print(input())"))
    job=call("/jobs/stress",body,status=202)["job_id"]
    found=wait(job,seconds=90)["stress_report"]
    assert found["checked"]==1 and found["hit"]["input"].strip()=="-1" and found["attempts"]<=12
    body["generator"]=program("print('a'*66000)")
    job=call("/jobs/stress",body,status=202)["job_id"]
    rejected=wait(job,seconds=90)
    assert rejected["status"]=="FAILED" and rejected["stress_report"] is None
    body["generator"]=program("print(input())")
    body["fast"]=program("import time; time.sleep(3)")
    job=call("/jobs/stress",body,status=202)["job_id"]
    timed=wait(job,seconds=90)
    assert timed["status"]=="TIMEOUT" and not timed["stress_report"]
    print("PASS single-job stress, budgets, minimization, privacy, truncation and deadlines",flush=True)


if __name__ == "__main__":
    check()
    check_aging_and_dlq()
    check_arena()
    check_stress()
