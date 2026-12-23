import test from "node:test";
import { snapshot, startOrder, contenders } from "../src/race.js";
test("race playback follows measured timestamps and queue order", () => {
  const group = JSON.parse(
    readFileSync(new URL("../src/race.json", import.meta.url)),
  );
  assert.deepEqual(
    group.slice(1).map((j) => j.priority),
    contenders,
  );
  assert.deepEqual(startOrder(group), ["HIGH", "MEDIUM", "LOW"]);
  assert.deepEqual(
    snapshot(group, Date.parse(group[3].created_at)).map((j) => j.status),
    ["RUNNING", "QUEUED", "QUEUED", "QUEUED"],
  );
  assert.deepEqual(snapshot(group, Infinity), group);
});
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  firstDifference,
  pending,
  elapsed,
  validate,
  summarize,
  filterJobs,
  runtime,
  waiting,
} from "../src/model.js";
import { samples, requestFor } from "../src/samples.js";
const records = JSON.parse(
  readFileSync(new URL("../src/recordings.json", import.meta.url)),
);
const jobs = records.map((r) => r.job);
test("recorded samples match the code, limits and actual outcomes", () => {
  assert.equal(records.length, samples.length);
  records.forEach(({ job, source, result, tests }, i) => {
    assert.deepEqual(
      requestFor({ ...job, code: source, tests }),
      requestFor(samples[i]),
    );
    assert.equal(job.status, samples[i].expected);
    assert.equal(job.retry_count, 0);
    assert.equal(pending(job), false);
    assert.ok(result.stdout || result.stderr);
    assert.ok(elapsed(job.created_at, job.started_at) >= 0);
    assert.ok(elapsed(job.started_at, job.completed_at) > 0);
  });
});
test("history separates timeouts, failures, and dead letters", () => {
  const counts = summarize(jobs);
  assert.equal(counts.completed, 5);
  assert.equal(counts.timeout, 1);
  assert.equal(counts.failed, 1);
  assert.equal(counts.dlq, 0);
  assert.equal(filterJobs(jobs, "", "DLQ", "").length, 0);
  assert.equal(filterJobs(jobs, "", "FAILED", "python").length, 1);
  assert.equal(
    filterJobs(jobs, jobs[0].job_id.slice(0, 7).toUpperCase(), "", "python")
      .length,
    1,
  );
});
test("the input limit is bytes, including multibyte strings", () => {
  assert.equal(validate("é".repeat(50000)), "");
  assert.ok(validate("é".repeat(50001)));
  assert.ok(validate("  "));
  assert.ok(validate("x\0y"));
});
test("a queued or cancelled job has no fabricated runtime", () => {
  for (const status of ["QUEUED", "CANCELLED"]) {
    assert.equal(runtime({ status }), "—");
    assert.equal(waiting({ status }), "—");
  }
  assert.equal(pending({ status: "QUEUED" }), true);
  assert.equal(pending({ status: "CANCELLED" }), false);
});

test("judge compares normalized text and locates the first differing code point", () => {
  assert.equal(firstDifference("a\r\nb\n", "a\nb  "), null);
  assert.deepEqual(firstDifference("a\n😀b", "a\n😀c"), {
    line: 2,
    column: 2,
    expected: "b",
    actual: "c",
  });
  assert.deepEqual(firstDifference("10", "1"), {
    line: 1,
    column: 2,
    expected: "0",
    actual: null,
  });
  assert.deepEqual(firstDifference("", "x"), {
    line: 1,
    column: 1,
    expected: null,
    actual: "x",
  });
});
test("the offline judge recording retains the actual failed case and the skipped input", () => {
  const results = filterJobs(jobs, "", "COMPLETED", "python", "Wrong Answer");
  assert.equal(results.length, 1);
  const rec = records.find((r) => r.job.job_id === results[0].job_id);
  assert.equal(rec.tests.length, 3);
  assert.deepEqual(rec.result.cases, ["Accepted", "Wrong Answer"]);
  assert.equal(rec.result.stdout.trim(), "10");
  assert.equal(rec.tests[1].expected, "-10");
});

import { pageUrl } from "../src/history.js";
test("history encodes filters and requests a specific offset", () => {
  const path = pageUrl(
    { q: "a&b", language: "", status: "COMPLETED", verdict: "Wrong Answer" },
    11,
    110,
  );
  assert.equal(
    path,
    "/jobs?limit=11&offset=110&q=a%26b&status=COMPLETED&verdict=Wrong+Answer",
  );
});
