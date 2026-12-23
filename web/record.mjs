import { readFileSync } from "node:fs";
const token =
  process.env.CJR_API_KEY ||
  readFileSync(new URL("../.local/api-keys", import.meta.url), "utf8")
    .split(/\r?\n/)[0]
    .split("=")[1];
// Explicit opt-in. Never read or export unrelated job history or user code.
import { writeFile } from "node:fs/promises";
import { samples, requestFor } from "./src/samples.js";
import { setTimeout as wait } from "node:timers/promises";

const base = "http://127.0.0.1:8000";
async function api(path, body) {
  const r = await fetch(base + path, {
    headers: { "X-API-Key": token },
    ...(body && {
      method: "POST",
      headers: { "X-API-Key": token, "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
    signal: AbortSignal.timeout(10000),
  });
  if (!r.ok) throw Error(`${path} returned ${r.status}`);
  return r.json();
}

const recordings = [];
await api("/health");
for (const s of [...samples].reverse()) {
  const { job_id } = await api("/jobs", requestFor(s));
  const path = "/jobs/" + job_id;
  let job;
  const deadline = Date.now() + 60000;
  do {
    await wait(200);
    job = await api(path);
  } while (["QUEUED", "RUNNING"].includes(job.status) && Date.now() < deadline);
  console.log(s.name, job.status, job.retry_count, "retries");
  if (s.expected !== job.status || job.retry_count || job.dlq_at) {
    throw Error("Unexpected result for " + s.name + ". Recording unchanged.");
  }
  const { stdout, stderr, verdict, cases, oom_killed } = await api(
    path + "/result",
  );
  if (
    s.tests &&
    (verdict !== "Wrong Answer" || cases.join(",") !== "Accepted,Wrong Answer")
  ) {
    throw Error("Unexpected judge outcome. Recording unchanged.");
  }
  recordings.unshift({
    job,
    result: { stdout, stderr, ...(s.tests && { verdict, cases, oom_killed }) },
    ...(s.tests && { tests: s.tests }),
    name: s.name,
    source: s.code,
  });
}
await writeFile(
  new URL("./src/recordings.json", import.meta.url),
  JSON.stringify(recordings, null, 2) + "\n",
);
