use super::*;
mod stress;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{io, process::Stdio, sync::OnceLock};
pub(super) use stress::run as stress;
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
    tokio::spawn(sweep_stopped());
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

// Do not race an active worker reading State.OOMKilled. A stopped container
// must be present on two consecutive sweeps, and removal is never forced.
async fn sweep_stopped() {
    let mut previous = std::collections::HashSet::<String>::new();
    loop {
        let list = timeout(
            Duration::from_secs(10),
            Command::new("docker")
                .args([
                    "ps",
                    "-aq",
                    "--no-trunc",
                    "--filter",
                    "label=cjr.judge=1",
                    "--filter",
                    "status=exited",
                    "--filter",
                    "status=dead",
                    "--filter",
                    "status=created",
                ])
                .kill_on_drop(true)
                .output(),
        )
        .await;
        if let Ok(Ok(out)) = list {
            if out.status.success() {
                let current = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .map(String::from)
                    .collect::<std::collections::HashSet<_>>();
                let stale = current.intersection(&previous).take(64).collect::<Vec<_>>();
                if !stale.is_empty() {
                    let _ = timeout(
                        Duration::from_secs(10),
                        Command::new("docker")
                            .arg("rm")
                            .args(stale)
                            .kill_on_drop(true)
                            .output(),
                    )
                    .await;
                }
                previous = current;
            }
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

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
        "--entrypoint=/local.sh",
    ]);
    if env::var("RUNNER_RUNTIME").as_deref() == Ok("runsc") {
        cmd.arg("--runtime=runsc");
    }
    let child = cmd
        .arg(format!("{prefix}{language}:latest"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    Ok(Runner { child, name })
}

fn failure(reason: String, retryable: bool) -> RunResult {
    RunResult {
        report: None,
        usage: Usage::default(),
        oom_killed: None,
        status: "FAILED",
        stdout: String::new(),
        stderr: reason,
        exit_code: None,
        retryable,
    }
}

enum Phase<'a> {
    Build(&'a mut Vec<u8>),
    Once(&'a str),
    Run(&'a [u8], &'a str),
}

async fn drive(
    job: &Job,
    db: &PgPool,
    runner: &mut Runner,
    phase: Phase<'_>,
) -> io::Result<RunResult> {
    let child = &mut runner.child;
    let source = job.code.as_deref().unwrap_or_default().as_bytes();
    let (name, input, bytes) = match &phase {
        Phase::Build(_) => ("build", "", source),
        Phase::Once(input) => ("once", *input, source),
        Phase::Run(artifact, input) => ("run", *input, *artifact),
    };
    let data = format!(
        "{} {} {}\n{}\n{}",
        name,
        job.language,
        job.timeout_seconds,
        STANDARD.encode(input),
        STANDARD.encode(bytes)
    );
    let mut writer = child.stdin.take().unwrap();
    writer.write_all(data.as_bytes()).await?;
    drop(writer);
    let mut log = child.stderr.take().unwrap();
    let cap = if matches!(phase, Phase::Build(_)) {
        13 * 1024 * 1024
    } else {
        1024 * 1024
    };
    let mut result = child.stdout.take().unwrap().take(cap);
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
                   dirty|=!job.hidden && live.len()>len;
                }
            }
            n=result.read_buf(&mut stdout),if !done=>{done=n?==0;}
            _=tick.tick()=>{
                let active=if dirty {
                  dirty=false;
                  let text=String::from_utf8_lossy(&live).replace('\0',"�");
                  sqlx::query("UPDATE jobs SET live_output=$3 WHERE id=$1 AND claim_generation=$2 AND status='RUNNING'").bind(job.id).bind(job.claim_generation).bind(text).execute(db).await.map(|r|r.rows_affected()==1)
                }else{
                  sqlx::query_scalar("SELECT EXISTS(SELECT FROM jobs WHERE id=$1 AND claim_generation=$2 AND status='RUNNING')").bind(job.id).bind(job.claim_generation).fetch_one(db).await
                };
                if !active.map_err(io::Error::other)?{return Ok(failure("Cancelled".into(),false))}
            }
        }
    }
    let status = child.wait().await?;
    if let Phase::Build(artifact) = phase {
        if status.success()
            && stdout.starts_with(b"CJR-BUILD\n")
            && stdout.len() > 10
            && stdout.len() <= 12 * 1024 * 1024 + 10
        {
            *artifact = stdout.split_off(10);
            return Ok(RunResult {
                status: "COMPLETED",
                ..failure(String::new(), false)
            });
        }
    }
    let output = std::process::Output {
        status,
        stdout,
        stderr: live,
    };
    let r = cloud_job_runner_execution::classify_runner_output(&output, &job.language);
    let data = serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap_or_default();
    if data["usage"]["timed_out"] == true {
        return Ok(RunResult {
            status: "TIMEOUT",
            usage: Usage {
                program_us: data["usage"]["program_us"].as_i64(),
                peak_kib: data["usage"]["peak_kib"].as_i64(),
                truncated: data["output_truncated"] == true,
            },
            ..failure("Program exceeded its time limit".into(), false)
        });
    }
    if output.status.success() && data["runner_status"] != "success" {
        return Ok(failure("Runner returned an invalid response".into(), true));
    }
    Ok(RunResult {
        report: None,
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

async fn execute(job: &Job, db: &PgPool, prefix: &str, phase: Phase<'_>) -> RunResult {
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
    // Only the in-container supervisor can declare TLE. A broken Docker
    // transport or startup watchdog is an infrastructure failure.
    let extra = if matches!(phase, Phase::Run(..)) {
        0
    } else {
        20
    };
    let mut run = timeout(
        Duration::from_secs(30 + extra + job.timeout_seconds as u64),
        drive(job, db, &mut runner, phase),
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
        Err(_) => failure("Container watchdog expired".into(), true),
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
        return (
            execute(job, db, prefix, Phase::Once(&job.input)).await,
            verdicts,
        );
    }
    let mut artifact = Vec::new();
    if cases.len() > 1 {
        let build = execute(job, db, prefix, Phase::Build(&mut artifact)).await;
        if build.status != "COMPLETED" || artifact.is_empty() {
            if !build.retryable {
                verdicts.push(verdict(&build, ""));
            }
            return (build, verdicts);
        }
    }
    let mut last = None;
    for case in cases {
        let input = case["stdin"].as_str().unwrap_or_default();
        let phase = if artifact.is_empty() {
            Phase::Once(input)
        } else {
            Phase::Run(&artifact, input)
        };
        let result = execute(job, db, prefix, phase).await;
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
            "UPDATE jobs SET passed_cases=$3 WHERE id=$1 AND claim_generation=$2 AND status='RUNNING'",
        )
        .bind(job.id)
        .bind(job.claim_generation)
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
