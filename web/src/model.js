export const pending = (job) =>
  !!job && ["QUEUED", "RUNNING", "SCHEDULED"].includes(job.status);
export const elapsed = (a, b) =>
  a && b ? Math.max(0, Date.parse(b) - Date.parse(a)) : null;
export const duration = (ms) =>
  ms == null ? "—" : ms < 1000 ? ms + " ms" : (ms / 1000).toFixed(2) + " s";
export const runtime = (job) =>
  duration(elapsed(job.started_at, job.completed_at));
export const waiting = (job) =>
  duration(elapsed(job.created_at, job.started_at));
export function validate(code) {
  if (!code.trim()) return "Write some code before running a job.";
  if (code.includes("\0")) return "Remove null characters from the code.";
  if (new TextEncoder().encode(code).length > 100000)
    return "Source exceeds the 100,000-byte limit.";
  return "";
}
export function filterJobs(jobs, query, status, language, verdict = "") {
  const term = query.trim().toLowerCase();
  return jobs.filter(
    (j) =>
      (!status || (status === "DLQ" ? j.dlq_at : j.status === status)) &&
      (!language || j.language === language) &&
      (!verdict || j.verdict === verdict) &&
      j.job_id.toLowerCase().includes(term),
  );
}
export function summarize(jobs) {
  const counts = {
    total_jobs: jobs.length,
    queued: 0,
    running: 0,
    completed: 0,
    failed: 0,
    timeout: 0,
    cancelled: 0,
    dlq: 0,
  };
  const durations = [];
  for (const job of jobs) {
    counts[job.status.toLowerCase()]++;
    if (job.dlq_at) counts.dlq++;
    const ms = elapsed(job.started_at, job.completed_at);
    if (ms > 0 && job.status !== "CANCELLED") durations.push(ms);
  }
  counts.avg_completion_time_seconds =
    durations.reduce((a, b) => a + b, 0) / 1000 / (durations.length || 1);
  return counts;
}
export function relative(value, now = Date.now()) {
  const seconds = Math.max(0, Math.floor((now - Date.parse(value)) / 1000));
  if (seconds < 5) return "Just now";
  if (seconds < 60) return seconds + "s ago";
  if (seconds < 3600) return Math.floor(seconds / 60) + "m ago";
  if (seconds < 86400) return Math.floor(seconds / 3600) + "h ago";
  return new Date(value).toLocaleDateString("en", {
    month: "short",
    day: "numeric",
  });
}

// Use the same CRLF and trailing whitespace rules as the Rust judge.
// Count Unicode code points, so supplementary characters count as one column.
export function firstDifference(expected, actual) {
  const normalize = (value) =>
    value.replaceAll("\r\n", "\n").replace(/\p{White_Space}+$/u, "");
  const a = Array.from(normalize(expected)),
    b = Array.from(normalize(actual));
  let line = 1,
    column = 1;
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    if (a[i] !== b[i])
      return { line, column, expected: a[i] ?? null, actual: b[i] ?? null };
    if (a[i] === "\n") {
      line++;
      column = 1;
    } else column++;
  }
  return null;
}
