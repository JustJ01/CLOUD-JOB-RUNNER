import { readFileSync } from "node:fs";
const token =
  process.env.CJR_API_KEY ||
  readFileSync(new URL("../.local/api-keys", import.meta.url), "utf8")
    .split(/\r?\n/)[0]
    .split("=")[1];
import { writeFile } from "node:fs/promises";
import { setTimeout as wait } from "node:timers/promises";
import { task, contenders, startOrder } from "./src/race.js";
import { pending } from "./src/model.js";

const base = "http://127.0.0.1:8000";
async function get(path = "/jobs", req) {
  const r = await fetch(base + path, {
    headers: { "X-API-Key": token },
    signal: AbortSignal.timeout(10000),
    ...(req && {
      method: "POST",
      headers: { "X-API-Key": token, "content-type": "application/json" },
      body: JSON.stringify(req),
    }),
  });
  if (!r.ok) throw Error("Failed to record the race, HTTP " + r.status);
  return r.json();
}
const deadline = Date.now() + 60000;
const ids = [];
async function submit(priority, delay) {
  const { job_id } = await get("/jobs", task(priority, delay));
  ids.push(job_id);
}
async function observe() {
  if (Date.now() > deadline)
    throw Error("Worker took too long. No recording saved.");
  await wait(130);
  return Promise.all(ids.map((id) => get("/jobs/" + id)));
}
await get("/health");
await submit("MEDIUM", 2);
let group = await observe();
while (group[0].status === "QUEUED") group = await observe();
if (group[0].status !== "RUNNING")
  throw Error("First job already finished. Try again.");
for (const priority of contenders) await submit(priority, 0.35);
do {
  group = await observe();
} while (group.some(pending));
if (
  group.some((j) => j.status !== "COMPLETED") ||
  group[3].created_at > group[0].completed_at
)
  throw Error("Use an idle, single-worker stack.");
console.log("Observed start order:", startOrder(group));
await writeFile(
  new URL("./src/race.json", import.meta.url),
  JSON.stringify(group, null, 2) + "\n",
);
