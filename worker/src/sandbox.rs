use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{io, process::Stdio, sync::OnceLock};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Child,
    sync::Mutex,
};

struct Runner {
    child: Child,
    name: String,
}
static WARM: OnceLock<Mutex<Option<Runner>>> = OnceLock::new();

pub async fn init(prefix: &str) {
    if env::var("REQUIRE_ROOTLESS").as_deref() == Ok("1") {
        let info = Command::new("docker")
            .args([
                "info",
                "--format",
                "{{json .SecurityOptions}} {{.CgroupVersion}} {{.CgroupDriver}}",
            ])
            .output()
            .await
            .expect("docker info");
        let data = String::from_utf8_lossy(&info.stdout);
        assert!(
            info.status.success() && data.contains("name=rootless") && data.contains(" 2 systemd"),
            "expected rootless Docker with delegated cgroup v2"
        );
        assert_eq!(env::var("RUNNER_RUNTIME").as_deref(), Ok("runsc"));
    }
    if env::var("RUNNER_RUNTIME").as_deref() == Ok("runsc") {
        let check = Command::new("docker")
            .args([
                "run",
                "--rm",
                "--runtime=runsc",
                "--network=none",
                "--read-only",
                "--cap-drop=ALL",
                "--memory=128m",
                "--pids-limit=64",
                "--entrypoint=/bin/true",
                &format!("{prefix}python:latest"),
            ])
            .status()
            .await;
        assert!(
            matches!(check,Ok(s) if s.success()),
            "gVisor preflight failed, refusing to start"
        );
    }
    if env::var("WARM_POOL").as_deref() == Ok("1") {
        let _ = WARM.set(Mutex::new(None));
        let prefix = prefix.to_string();
        tokio::spawn(async move {
            loop {
                {
                    let mut slot = WARM.get().unwrap().lock().await;
                    if slot
                        .as_mut()
                        .is_none_or(|r| !matches!(r.child.try_wait(), Ok(None)))
                    {
                        *slot = launch(&prefix, "python", 256, false).ok();
                    }
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        });
    }
}

// Both paths use the same shell transport. No untrusted data enters a
// command string. The sandbox waits on stdin once and can run only one case.
fn launch(prefix: &str, language: &str, memory: i32, judge: bool) -> io::Result<Runner> {
    let name = format!("cjrun-{}", Uuid::new_v4().simple());
    let mut cmd = Command::new("docker");
    cmd.arg("run");
    // Docker discards State.OOMKilled on auto-removal. Keep only judged
    // containers for inspection, and always clean them up after reading it.
    if judge {
        cmd.arg("--label=cjr.judge=1");
    } else {
        cmd.arg("--rm");
    }
    cmd.args([
        "-i",
        "--name",
        &name,
        "--pull=never",
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--init",
        "--pids-limit=64",
        "--ulimit=nofile=128:128",
        "--cpus=1",
        "--memory",
        &format!("{memory}m"),
        "--memory-swap",
        &format!("{memory}m"),
        "--tmpfs",
        "/tmp:rw,noexec,nosuid,size=32m",
        "--tmpfs",
        "/work:rw,nosuid,exec,mode=1777,size=64m",
        "--stop-timeout=1",
        "--entrypoint=/bin/sh",
    ]);
    if env::var("RUNNER_RUNTIME").as_deref() == Ok("runsc") {
        cmd.arg("--runtime=runsc");
    }
    let child = cmd
        .arg(format!("{prefix}{language}:latest"))
        .args([
            "-c",
            r#"
        set -eu
        IFS= read -r JOB_ID || exit 0
        IFS= read -r code
        IFS= read -r input
        IFS= read -r limit
        JOB_CODE=$(printf %s "$code" | base64 -d)
        export JOB_ID JOB_CODE CJR_STREAM=1
        printf %s "$input" | base64 -d > /work/stdin
        exec timeout -s KILL "$limit" /runner.sh < /work/stdin
    "#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    Ok(Runner { child, name })
}

fn failure(reason: String, retryable: bool) -> RunResult {
    RunResult {
        usage: Usage::default(),
        oom_killed: None,
        status: "FAILED",
        stdout: String::new(),
        stderr: reason,
        exit_code: None,
        retryable,
    }
}

async fn drive(job: &Job, db: &PgPool, runner: &mut Runner, input: &str) -> io::Result<RunResult> {
    let child = &mut runner.child;
    let data = format!(
        "{}\n{}\n{}\n{}\n",
        job.id,
        STANDARD.encode(job.code.as_deref().unwrap_or_default()),
        STANDARD.encode(input),
        job.timeout_seconds + 3
    );
    let mut writer = child.stdin.take().unwrap();
    writer.write_all(data.as_bytes()).await?;
    drop(writer);
    let mut log = child.stderr.take().unwrap();
    let mut result = child.stdout.take().unwrap().take(1024 * 1024);
    let mut stdout = Vec::new();
    let mut live = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(180));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut chunk = [0; 8192];
    let mut open = true;
    let mut dirty = false;
    let mut done = false;
    while open || !done {
        tokio::select! {
            n=log.read(&mut chunk),if open=>{
                let n=n?;
                open=n>0;
                if open{
                   let len=live.len();
                   live.extend_from_slice(&chunk[..n.min(65536-len)]);
                   dirty|=live.len()>len;
                }
            }
            n=result.read_buf(&mut stdout),if !done=>{done=n?==0;}
            _=tick.tick()=>{
                let active=if dirty {
                  dirty=false;
                  let text=String::from_utf8_lossy(&live).replace('\0',"�");
                  sqlx::query("UPDATE jobs SET live_output=$3 WHERE id=$1 AND batch_nonce=$2 AND status='RUNNING'").bind(job.id).bind(job.batch_nonce).bind(text).execute(db).await.map(|r|r.rows_affected()==1)
                }else{
                  sqlx::query_scalar("SELECT EXISTS(SELECT FROM jobs WHERE id=$1 AND batch_nonce=$2 AND status='RUNNING')").bind(job.id).bind(job.batch_nonce).fetch_one(db).await
                };
                if !active.map_err(io::Error::other)?{return Ok(failure("Cancelled".into(),false))}
            }
        }
    }
    let status = child.wait().await?;
    let output = std::process::Output {
        status,
        stdout,
        stderr: live,
    };
    let r = cloud_job_runner_execution::classify_runner_output(&output, &job.language);
    let data = serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap_or_default();
    Ok(RunResult {
        usage: Usage {
            program_us: data["usage"]["program_us"].as_i64().filter(|v| *v >= 0),
            peak_kib: data["usage"]["peak_kib"].as_i64().filter(|v| *v > 0),
            truncated: data["output_truncated"].as_bool().unwrap_or(false),
        },
        oom_killed: None,
        status: r.status,
        stdout: r.stdout.replace('\0', "�"),
        stderr: r.stderr.replace('\0', "�"),
        exit_code: r.exit_code,
        retryable: r.retryable,
    })
}

async fn execute(job: &Job, db: &PgPool, prefix: &str, input: &str) -> RunResult {
    let judge = job.cases != "[]";
    let warm = if let (Some(pool), "python", 256) = (
        WARM.get().filter(|_| !judge),
        job.language.as_str(),
        job.memory_limit_mb,
    ) {
        pool.lock().await.take()
    } else {
        None
    };
    let mut runner = match warm
        .map(Ok)
        .unwrap_or_else(|| launch(prefix, &job.language, job.memory_limit_mb, judge))
    {
        Ok(r) => r,
        Err(e) => return failure(format!("Runner start: {e}"), true),
    };
    let mut run = timeout(
        Duration::from_secs((job.timeout_seconds + 2) as u64),
        drive(job, db, &mut runner, input),
    )
    .await;
    if judge {
        if let Ok(Ok(ref mut outcome)) = run {
            if runner.child.id().is_none() {
                let state = timeout(
                    Duration::from_secs(3),
                    Command::new("docker")
                        .args([
                            "container",
                            "inspect",
                            "--format",
                            "{{.State.OOMKilled}}",
                            &runner.name,
                        ])
                        .kill_on_drop(true)
                        .output(),
                )
                .await;
                match state {
                    Ok(Ok(output)) if output.status.success() => {
                        outcome.oom_killed =
                            String::from_utf8_lossy(&output.stdout).trim().parse().ok();
                        if outcome.oom_killed == Some(true) {
                            outcome.status = "FAILED";
                            outcome.retryable = false;
                            outcome.stderr = "Docker reported an out-of-memory kill".into();
                        }
                    }
                    _ => eprintln!("Unable to inspect memory outcome for {}", job.id),
                }
            }
        }
    }
    if judge || !matches!(run, Ok(Ok(_))) || runner.child.id().is_some() {
        let _ = runner.child.kill().await;
        let _ = timeout(
            Duration::from_secs(3),
            Command::new("docker")
                .args(["rm", "-f", &runner.name])
                .kill_on_drop(true)
                .output(),
        )
        .await;
    }
    match run {
        Err(_) => RunResult {
            status: "TIMEOUT",
            ..failure("Execution timed out".into(), false)
        },
        Ok(Err(e)) => failure(format!("Runner transport: {e}"), true),
        Ok(Ok(r)) => r,
    }
}
fn verdict(r: &RunResult, expected: &str) -> &'static str {
    if r.status == "TIMEOUT" {
        "TLE"
    } else if r.oom_killed == Some(true) {
        "MLE"
    } else if r.status != "COMPLETED" {
        "Runtime Error"
    } else if !r.usage.truncated
        && r.stdout.replace("\r\n", "\n").trim_end() == expected.replace("\r\n", "\n").trim_end()
    {
        "Accepted"
    } else {
        "Wrong Answer"
    }
}

pub(super) async fn judge(job: &Job, db: &PgPool, prefix: &str) -> (RunResult, Vec<&'static str>) {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(&job.cases).expect("API stores validated test cases");
    let mut verdicts = Vec::new();
    if cases.is_empty() {
        return (execute(job, db, prefix, &job.input).await, verdicts);
    }
    let mut last = None;
    for case in cases {
        let result = execute(job, db, prefix, case["stdin"].as_str().unwrap_or_default()).await;
        if result.retryable {
            return (result, vec![]);
        }
        let v = verdict(&result, case["expected"].as_str().unwrap_or_default());
        verdicts.push(v);
        last = Some(result);
        if v != "Accepted" {
            break;
        }
        // Progress is tied to this claim. Stop before launching another case on cancellation.
        let updated = sqlx::query(
            "UPDATE jobs SET passed_cases=$3 WHERE id=$1 AND batch_nonce=$2 AND status='RUNNING'",
        )
        .bind(job.id)
        .bind(job.batch_nonce)
        .bind(verdicts.len() as i32)
        .execute(db)
        .await;
        if !matches!(updated,Ok(ref r) if r.rows_affected()==1) {
            return (failure("Claim no longer active".into(), true), vec![]);
        }
    }
    (last.unwrap(), verdicts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn memory_verdict_requires_docker_evidence() {
        let mut result = failure("MemoryError: std::bad_alloc".into(), false);
        result.exit_code = Some(137);
        for state in [None, Some(false)] {
            result.oom_killed = state;
            assert_eq!(verdict(&result, ""), "Runtime Error");
        }
        result.oom_killed = Some(true);
        assert_eq!(verdict(&result, ""), "MLE");
        result.status = "TIMEOUT";
        assert_eq!(verdict(&result, ""), "TLE");
    }
}
