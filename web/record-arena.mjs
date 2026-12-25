// Explicit local recording. Only publish fields from these fixed sample runs.
import { readFile, writeFile } from "node:fs/promises";
import assert from "node:assert/strict";
import { setTimeout as wait } from "node:timers/promises";
import { stressRequest, measureGrowth } from "./src/experiments.js";
import {
  answer,
  stressDefaults,
  starters,
  raceDefaults,
  growthDefault,
} from "./src/arena-samples.js";

const keys = Object.fromEntries(
  (await readFile(new URL("../.local/api-keys", import.meta.url), "utf8"))
    .trim()
    .split(/\r?\n/)
    .map((l) => l.split("=")),
);
async function api(path, body, owner = "demo", expected) {
  const r = await fetch("http://127.0.0.1:8000" + path, {
    headers: { "X-API-Key": keys[owner], "Content-Type": "application/json" },
    ...(body && { body: JSON.stringify(body), method: "POST" }),
    signal: AbortSignal.timeout(10000),
  });
  if (expected) {
    assert.equal(r.status, expected);
    return;
  }
  if (!r.ok) throw Error(path + " returned " + r.status);
  return r.json();
}
async function run(solution, stdin) {
  const { job_id } = await api("/jobs", {
    ...solution,
    stdin,
    timeout: 10,
    memory_limit: 512,
    priority: "LOW",
  });
  for (let i = 0; i < 300; i++) {
    await wait(200);
    const result = await api("/jobs/" + job_id + "/result");
    if (!["RUNNING", "QUEUED"].includes(result.status)) {
      if (result.status !== "COMPLETED")
        throw Error(
          solution.language +
            " " +
            result.status +
            " " +
            result.stderr?.slice(0, 130),
        );
      assert.ok(
        result.program_us > 0 && result.peak_kib > 0,
        "Program timing and memory required",
      );
      return result;
    }
  }
  throw Error("Sample timed out");
}

const { job_id: stressId } = await api(
  "/jobs/stress",
  stressRequest(stressDefaults, 42, 4),
);
let mismatch;
for (let i = 0; i < 500; i++) {
  const r = await api("/jobs/" + stressId + "/result");
  if (r.status === "COMPLETED") {
    mismatch = r.stress_report;
    break;
  }
  if (!["QUEUED", "RUNNING"].includes(r.status))
    throw Error(r.stderr || r.status);
  await wait(450);
}
assert.ok(mismatch.hit);
console.log("Counterexample confirmed", mismatch.checked, mismatch.attempts);
const room = await api("/battles", {});
const base = "/battles/" + room.id;
const host = { language: "python", code: starters.python };
await api(base, undefined, "guest", 404);
await api(base + "/submit", host, "demo", 409);
await api(base + "/join", {}, "guest");
await api(base + "/submit", { ...host, tests: [] }, "guest", 422);
const battle = [];
const start = performance.now();
async function recordUntil(done) {
  for (let i = 0; i < 600; i++) {
    const state = await api(base);
    for (const side of [state.host, state.guest])
      assert.deepEqual(Object.keys(side).sort(), ["passed", "status"]);
    const { host, guest, winner } = state;
    const last = battle.at(-1);
    if (
      !last ||
      JSON.stringify([host, guest, winner]) !==
        JSON.stringify([last.host, last.guest, last.winner])
    )
      battle.push({
        ms: Math.round(performance.now() - start),
        host,
        guest,
        winner,
      });
    if (done(state)) return;
    await wait(160);
  }
  throw Error("Battle timed out");
}
await recordUntil(() => true);
const { job_id } = await api(base + "/submit", host);
await api("/jobs/" + job_id + "/submission", undefined, "guest", 404);
await api(base + "/submit", host, "demo", 409);
await recordUntil((s) => s.host.status === "Wrong Answer");
const fixed = {
  ...host,
  code: host.code
    .replace("best = current = 0", "best = current = a[0]")
    .replace("in a:", "in a[1:]:"),
};
await api(base + "/submit", fixed, "guest");
await recordUntil((s) => s.winner === "guest");
assert.equal(battle.at(-1).host.passed, 3);
assert.equal(battle.at(-1).guest.passed, 5);
await api(base + "/submit", host, "demo", 409);
console.log("Private room, progress, winner and admission checks passed");
const race = [];
const origin = performance.now();
await Promise.all(
  Object.entries(raceDefaults).map(async ([language, code]) => {
    const r = await run({ language, code }, "100000\n");
    assert.equal(r.stdout.trim(), answer(100000));
    race.push({
      language,
      ms: r.program_us / 1000,
      kib: r.peak_kib,
      at: Math.round(performance.now() - origin),
      correct: true,
    });
  }),
);
console.log("Race", race);
const growth = await measureGrowth(growthDefault, run, () => {});
console.log(
  "Medians",
  growth.map((p) => p.ms),
);
await writeFile(
  new URL("./src/arena-recording.json", import.meta.url),
  JSON.stringify({ mismatch, race, growth, battle }, null, 2) + "\n",
);
