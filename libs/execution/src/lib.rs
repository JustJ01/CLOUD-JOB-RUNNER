//! Interpret the structured result from a Docker runner and classify failures.
use serde::Deserialize;

/// Classified outcome of one runner invocation.
pub struct ExecOutcome {
    /// `"COMPLETED"` or `"FAILED"` (timeouts are reported by the caller).
    pub status: &'static str,
    /// The user program's exit code, when it ran.
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub retryable: bool,
}

// Runners print this JSON to distinguish
// runner execution status from user program results.
#[derive(Deserialize, Debug)]
struct RunnerResult {
    runner_status: String,
    compilation_failed: bool,
    user_exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    #[allow(dead_code)]
    execution_time_ms: Option<u64>,
    #[allow(dead_code)]
    metadata: Option<serde_json::Value>,
}

/// Keep the tail of large outputs so rows stay bounded.
fn tail_capped(text: &str) -> String {
    text.chars()
        .rev()
        .take(65_536)
        .collect::<String>()
        .chars()
        .rev()
        .collect()
}

/// Classify a finished runner invocation (structured JSON preferred,
/// heuristic fallback).
pub fn classify_runner_output(output: &std::process::Output, language: &str) -> ExecOutcome {
    match serde_json::from_str::<RunnerResult>(String::from_utf8_lossy(&output.stdout).trim()) {
        Ok(runner_result) => {
            // Runner succeeded - check user program result
            if runner_result.runner_status == "success" {
                if runner_result.compilation_failed {
                    // Compilation failure is a user error - don't retry
                    ExecOutcome {
                        status: "FAILED",
                        exit_code: None,
                        stdout: tail_capped(&runner_result.stdout),
                        stderr: tail_capped(&runner_result.stderr),
                        retryable: false,
                    }
                } else if let Some(exit_code) = runner_result.user_exit_code {
                    // User program ran
                    if exit_code == 0 {
                        ExecOutcome {
                            status: "COMPLETED",
                            exit_code: Some(exit_code),
                            stdout: tail_capped(&runner_result.stdout),
                            stderr: tail_capped(&runner_result.stderr),
                            retryable: false,
                        }
                    } else {
                        // User program failed - don't retry
                        ExecOutcome {
                            status: "FAILED",
                            exit_code: Some(exit_code),
                            stdout: tail_capped(&runner_result.stdout),
                            stderr: tail_capped(&runner_result.stderr),
                            retryable: false,
                        }
                    }
                } else {
                    // No exit code - shouldn't happen
                    ExecOutcome {
                        status: "FAILED",
                        exit_code: None,
                        stdout: tail_capped(&runner_result.stdout),
                        stderr: tail_capped(&runner_result.stderr),
                        retryable: false,
                    }
                }
            } else {
                // Runner failed - infrastructure issue, retry
                ExecOutcome {
                    status: "FAILED",
                    exit_code: None,
                    stdout: tail_capped(&runner_result.stdout),
                    stderr: tail_capped(&format!("Runner failure: {}", runner_result.stderr)),
                    retryable: true,
                }
            }
        }
        Err(_parse_err) => fallback_classify_result(output, language),
    }
}

// Fallback: heuristic classification for non-JSON output (old runner images,
// or a runner that died before printing). Kept for backward compatibility.
fn fallback_classify_result(output: &std::process::Output, language: &str) -> ExecOutcome {
    if output.status.success() {
        return ExecOutcome {
            status: "COMPLETED",
            exit_code: output.status.code(),
            stdout: tail_capped(&String::from_utf8_lossy(&output.stdout)),
            stderr: tail_capped(&String::from_utf8_lossy(&output.stderr)),
            retryable: false,
        };
    }

    let stderr = String::from_utf8_lossy(&output.stderr);

    let is_compilation_failure = match language {
        "cpp" => {
            stderr.contains("error:") && (stderr.contains("g++") || stderr.contains("compilation"))
        }
        "rust" => stderr.contains("error:") || stderr.contains("error[E"),
        "java" => stderr.contains("error:") && stderr.contains("javac"),
        "python" => stderr.contains("SyntaxError") || stderr.contains("IndentationError"),
        _ => false,
    };

    // Resource exhaustion inside the job's own limits is deterministic for
    // the same job: retrying an OOM-killed or fork-exhausted job just repeats
    // the outcome, so these are user failures, not infrastructure failures.
    // (Exit 137 = SIGKILL, which under a per-job memory limit means the OOM
    // killer fired. "Cannot fork" means the job hit its process limit, which
    // also starves the runner's own post-processing, so no JSON exists.)
    let oom_killed = output.status.code() == Some(137);
    let resource_exhausted = oom_killed
        || stderr.contains("Cannot fork")
        || stderr.contains("can't fork")
        || stderr.contains("MemoryError")
        || stderr.contains("OutOfMemoryError")
        || stderr.contains("out of memory");

    ExecOutcome {
        status: "FAILED",
        exit_code: output.status.code(),
        stdout: tail_capped(&String::from_utf8_lossy(&output.stdout)),
        stderr: tail_capped(&String::from_utf8_lossy(&output.stderr)),
        retryable: !is_compilation_failure && !resource_exhausted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Output;

    // Portable ExitStatus construction: from_raw takes the wait-status
    // encoding on unix (exit code in the high byte) and the plain exit
    // code on Windows. classify() only reads success()/code(), which
    // behave identically for normally-exited children on both.
    #[cfg(unix)]
    fn exited(code: i32) -> std::process::ExitStatus {
        std::os::unix::process::ExitStatusExt::from_raw(code << 8)
    }

    #[cfg(windows)]
    fn exited(code: i32) -> std::process::ExitStatus {
        std::os::windows::process::ExitStatusExt::from_raw(code as u32)
    }

    fn output_of(status: std::process::ExitStatus, stdout: &str, stderr: &str) -> Output {
        Output {
            status,
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn json_success_classifies_completed() {
        let json = r#"{"runner_status":"success","compilation_failed":false,"user_exit_code":0,"stdout":"hi\n","stderr":"","execution_time_ms":12,"metadata":null}"#;
        let out = classify_runner_output(&output_of(exited(0), json, ""), "python");
        assert_eq!(out.status, "COMPLETED");
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(out.stdout, "hi\n");
        assert!(!out.retryable);
    }

    #[test]
    fn json_compilation_failure_is_final() {
        let json = r#"{"runner_status":"success","compilation_failed":true,"user_exit_code":null,"stdout":"","stderr":"error[E0425]","execution_time_ms":9,"metadata":null}"#;
        let out = classify_runner_output(&output_of(exited(0), json, ""), "rust");
        assert_eq!(out.status, "FAILED");
        assert!(!out.retryable);
    }

    #[test]
    fn json_runner_failure_is_retryable() {
        let json = r#"{"runner_status":"failure","compilation_failed":false,"user_exit_code":null,"stdout":"","stderr":"rustc: gone","execution_time_ms":3,"metadata":null}"#;
        let out = classify_runner_output(&output_of(exited(0), json, ""), "rust");
        assert_eq!(out.status, "FAILED");
        assert!(out.retryable);
        assert!(out.stderr.contains("Runner failure:"));
    }

    #[test]
    fn fallback_oom_is_not_retryable() {
        // SIGKILL exit with no JSON: OOM-killed user program.
        let out = classify_runner_output(&output_of(exited(137), "", "Killed"), "python");
        assert_eq!(out.status, "FAILED");
        assert!(!out.retryable);
    }

    #[test]
    fn fallback_unknown_exit_is_retryable() {
        let out = classify_runner_output(&output_of(exited(1), "", "boom"), "python");
        assert_eq!(out.status, "FAILED");
        assert!(out.retryable);
    }

    #[test]
    fn fallback_truncates_long_outputs() {
        let big = "x".repeat(100_000);
        let out = classify_runner_output(&output_of(exited(0), &big, ""), "python");
        assert_eq!(out.status, "COMPLETED");
        assert!(out.stdout.len() <= 65_536);
        assert!(out.stdout.ends_with('x'));
    }

    #[test]
    fn structured_result_truncates_long_outputs() {
        let big = "x".repeat(100_000);
        let json = serde_json::json!({
            "runner_status": "success",
            "compilation_failed": false,
            "user_exit_code": 0,
            "stdout": big,
            "stderr": "",
            "execution_time_ms": 1,
            "metadata": null
        })
        .to_string();
        let out = classify_runner_output(&output_of(exited(0), &json, ""), "python");
        assert_eq!(out.stdout.len(), 65_536);
    }
}
