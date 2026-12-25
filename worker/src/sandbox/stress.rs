//! A single LOW job owns three role containers. Never run the generator,
//! reference or contestant program on the worker itself.
use super::*;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};

type Outcome<T> = Result<T, Box<RunResult>>;

fn rejected<T>(result: RunResult) -> Outcome<T> {
    Err(Box::new(result))
}

fn transport(err: io::Error) -> RunResult {
    failure(format!("Stress runner transport: {err}"), true)
}

struct Session {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    role: &'static str,
}
impl Session {
    async fn open(
        runner: &mut Runner,
        role: &'static str,
        language: &str,
        code: &str,
        limit: i32,
    ) -> Outcome<Self> {
        let mut session = Self {
            input: runner.child.stdin.take().unwrap(),
            output: BufReader::new(runner.child.stdout.take().unwrap()),
            role,
        };
        let header = format!("stress {language} {limit}\n{}\n", STANDARD.encode(code));
        session
            .input
            .write_all(header.as_bytes())
            .await
            .map_err(transport)?;
        let ready = session.line(64 * 1024).await?;
        if ready != "READY\n" {
            let data = serde_json::from_str::<Value>(&ready).unwrap_or_default();
            let message = data["stderr"].as_str().unwrap_or("Build failed");
            return rejected(failure(
                format!("{role}: {message}").replace('\0', "�"),
                false,
            ));
        }
        Ok(session)
    }
    async fn line(&mut self, cap: u64) -> Outcome<String> {
        let mut line = String::new();
        (&mut self.output)
            .take(cap)
            .read_line(&mut line)
            .await
            .map_err(transport)?;
        if !line.ends_with('\n') {
            return rejected(failure(
                format!("{} runner stopped unexpectedly", self.role),
                true,
            ));
        }
        Ok(line)
    }
    async fn eval(&mut self, input: &str) -> Outcome<String> {
        self.input
            .write_u32(input.len() as u32)
            .await
            .map_err(transport)?;
        self.input
            .write_all(input.as_bytes())
            .await
            .map_err(transport)?;
        let line = self.line(100).await?;
        let parts = line
            .split_whitespace()
            .map(str::parse::<usize>)
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_default();
        let [code, expired, a, b] = parts.as_slice() else {
            return rejected(failure("Invalid stress runner response".into(), true));
        };
        if *a > 65537 || *b > 4096 {
            return rejected(failure("Invalid stress runner lengths".into(), true));
        }
        let mut bytes = vec![0; a + b];
        self.output
            .read_exact(&mut bytes)
            .await
            .map_err(transport)?;
        if *expired != 0 {
            return rejected(RunResult {
                status: "TIMEOUT",
                ..failure(
                    format!("{} exceeded its program time limit", self.role),
                    false,
                )
            });
        }
        if *code != 0 || *a > 65536 {
            let message = if *a > 65536 {
                "Output exceeded 64 KiB".into()
            } else {
                format!(
                    "exit {code} {}",
                    String::from_utf8_lossy(&bytes[*a..]).replace('\0', "�")
                )
            };
            return rejected(failure(format!("{}: {message}", self.role), false));
        }
        bytes.truncate(*a);
        String::from_utf8(bytes).map_err(|_| {
            Box::new(failure(
                format!("{} must emit UTF-8 text", self.role),
                false,
            ))
        })
    }
}

async fn compare(
    fast: &mut Session,
    reference: &mut Session,
    input: &str,
) -> Outcome<Option<Value>> {
    let (a, b) = tokio::join!(fast.eval(input), reference.eval(input));
    let (a, b) = (a?, b?);
    Ok(
        (a.replace("\r\n", "\n").trim_end() != b.replace("\r\n", "\n").trim_end())
            .then(|| json!({"input":input,"fast":a,"reference":b})),
    )
}

// Prefer retaining the count prefix on length-prefixed sequences. Each
// candidate must be strictly shorter and must still fail a real comparison.
fn reductions(input: &str) -> Vec<String> {
    let text = input.trim_end();
    let words: Vec<_> = text.split_whitespace().collect();
    let lines: Vec<_> = text.lines().collect();
    let mut result = Vec::new();
    let mut add = |mut s: String| {
        if input.ends_with('\n') {
            s.push('\n');
        }
        if !s.trim().is_empty() && s.len() < input.len() && !result.contains(&s) {
            result.push(s);
        }
    };
    if let [first, items @ ..] = words.as_slice() {
        if first.parse::<usize>() == Ok(items.len()) && items.len() > 1 {
            let half = items.len().div_ceil(2);
            for part in [
                &items[..half],
                &items[half..],
                &items[1..],
                &items[..items.len() - 1],
            ] {
                add(format!("{}\n{}", part.len(), part.join(" ")));
            }
            return result;
        }
    }
    if lines.len() > 1 {
        add(lines[..lines.len().div_ceil(2)].join("\n"));
        add(lines[1..].join("\n"));
    }
    if words.len() > 1 {
        add(words[..words.len().div_ceil(2)].join(" "));
        add(words.last().unwrap().to_string());
    } else if let Ok(n) = text.parse::<i64>() {
        for v in [0, 1, -1, n / 2] {
            add(v.to_string());
        }
    }
    result
}

async fn search(
    job: &Job,
    db: &PgPool,
    prefix: &str,
    spec: &Value,
    runners: &mut Vec<Runner>,
) -> Outcome<Value> {
    let rounds = spec["rounds"]
        .as_u64()
        .filter(|r| (1..=500).contains(r))
        .ok_or_else(|| failure("Invalid stress budget".into(), false))?;
    let seed = spec["seed"]
        .as_u64()
        .filter(|n| *n <= i32::MAX as u64)
        .ok_or_else(|| failure("Invalid seed".into(), false))?;
    let programs = [
        (
            "Generator",
            spec["generator"]["language"].as_str(),
            spec["generator"]["code"].as_str(),
        ),
        (
            "Fast solution",
            Some(job.language.as_str()),
            job.code.as_deref(),
        ),
        (
            "Reference",
            spec["reference"]["language"].as_str(),
            spec["reference"]["code"].as_str(),
        ),
    ];
    let mut sessions = Vec::new();
    for (role, language, code) in programs {
        let Some(language @ ("cpp" | "rust" | "python" | "java")) = language else {
            return rejected(failure("Invalid role language".into(), false));
        };
        runners.push(launch(prefix, language, job.memory_limit_mb, false).map_err(transport)?);
        let handle = runners.last_mut().unwrap();
        let session = Session::open(
            handle,
            role,
            language,
            code.unwrap_or_default(),
            job.timeout_seconds,
        );
        sessions.push(
            timeout(Duration::from_secs(50), session)
                .await
                .map_err(|_| failure("Stress runner startup watchdog".into(), true))??,
        );
    }
    let [generator, fast, reference] = sessions.as_mut_slice() else {
        unreachable!()
    };
    for checked in 1..=rounds {
        let current = seed + checked - 1;
        let input = generator.eval(&format!("{current}\n")).await?;
        if input.contains('\0') {
            return rejected(failure("Generator emitted a null byte".into(), false));
        }
        let mismatch = compare(fast, reference, &input).await?;
        if checked % 5 == 0 || mismatch.is_some() || checked == rounds {
            let updated=sqlx::query("UPDATE jobs SET stress_checked=$3 WHERE id=$1 AND claim_generation=$2 AND status='RUNNING'")
                .bind(job.id).bind(job.claim_generation).bind(checked as i32).execute(db).await;
            if !matches!(updated,Ok(ref r) if r.rows_affected()==1) {
                return rejected(failure("Stress claim lost".into(), true));
            }
        }
        if let Some(original) = mismatch {
            let mut hit = original.clone();
            let mut seen = std::collections::HashSet::new();
            while seen.len() < 12 {
                let next = reductions(hit["input"].as_str().unwrap())
                    .into_iter()
                    .find(|x| seen.insert(x.clone()));
                let Some(next) = next else { break };
                match compare(fast, reference, &next).await {
                    Ok(Some(smaller)) => hit = smaller,
                    Err(e) if e.retryable => return Err(e),
                    _ => {} // Invalid shorter input or both solutions agree.
                }
            }
            return Ok(
                json!({"checked":checked,"seed":current,"attempts":seen.len(),"original":original,"hit":hit}),
            );
        }
    }
    Ok(json!({"checked":rounds,"hit":null}))
}

async fn cancellation(job: &Job, db: &PgPool) -> RunResult {
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        match sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM jobs WHERE id=$1 AND claim_generation=$2 AND status='RUNNING')",
        )
        .bind(job.id)
        .bind(job.claim_generation)
        .fetch_one(db)
        .await
        {
            Ok(true) => {}
            Ok(false) => return failure("Cancelled".into(), false),
            Err(_) => return failure("Stress claim check failed".into(), true),
        }
    }
}

pub(crate) async fn run(job: &Job, db: &PgPool, prefix: &str, spec: &str) -> RunResult {
    let spec: Value = serde_json::from_str(spec).unwrap_or_default();
    let mut runners = Vec::new();
    let result = tokio::select! {
        res=search(job,db,prefix,&spec,&mut runners)=>res,
        reason=cancellation(job,db)=>rejected(reason),
        _=tokio::time::sleep(Duration::from_secs(180))=>rejected(RunResult{status:"TIMEOUT",..failure("Stress job exceeded its 180 second budget".into(),false)}),
    };
    // Dropping the sessions closes stdin. Force removal also covers a child
    // still computing when cancellation or the aggregate deadline fired.
    if !runners.is_empty() {
        let mut remove = Command::new("docker");
        remove
            .args(["rm", "-f"])
            .args(runners.iter().map(|r| &r.name))
            .kill_on_drop(true);
        let _ = timeout(Duration::from_secs(8), remove.output()).await;
    }
    match result {
        Ok(report) => RunResult {
            status: "COMPLETED",
            report: Some(report.to_string()),
            exit_code: Some(0),
            stdout: format!(
                "{} inputs checked. {}",
                report["checked"],
                if report["hit"].is_null() {
                    "All matched."
                } else {
                    "Counterexample found."
                }
            ),
            ..failure(String::new(), false)
        },
        Err(e) => *e,
    }
}
