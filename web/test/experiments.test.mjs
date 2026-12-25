import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  estimate,
  measureGrowth,
  stressRequest,
  sizes,
} from "../src/experiments.js";
import { answer } from "../src/arena-samples.js";

const ok = (stdout) => ({ status: "COMPLETED", stdout });
const noop = () => {};

test("stress requests preserve three programs in one bounded submission", () => {
  const group = { fast: "a", reference: "b", generator: "c" };
  assert.deepEqual(stressRequest(group, 42, 500), {
    ...group,
    rounds: 500,
    seed: 42,
  });
});
test("invalid stress budgets are rejected before submission", () => {
  for (const rounds of [0, -1, 501, 2.1, NaN])
    assert.throws(() => stressRequest({}, 0, rounds), /iterations/);
});
test("every stress seed fits the server range", () => {
  for (const seed of [-1, 1.1, 2147483647])
    assert.throws(() => stressRequest({}, seed, 2), /seed/);
  assert.equal(stressRequest({}, 2147483647, 1).seed, 2147483647);
});

test("growth fits distinguish noiseless models and reject flat or decreasing samples", async () => {
  for (const [name, fn] of [
    ["O(n)", (n) => n],
    ["O(n log n)", (n) => n * Math.log(n)],
    ["O(n²)", (n) => n * n],
  ]) {
    assert.equal(
      estimate(sizes.map((n) => ({ n, ms: 30 + fn(n) }))).name,
      name,
    );
  }
  assert.equal(estimate(sizes.map((n) => ({ n, ms: 10 }))), null);
  assert.equal(estimate(sizes.map((n) => ({ n, ms: 100001 - n }))), null);
  let count = 0;
  const points = await measureGrowth(
    {},
    async () => ({ ...ok(""), program_us: [1000, 90000, 2000][count++ % 3] }),
    noop,
  );
  assert.equal(count, 15);
  assert.ok(points.every((p) => p.ms === 2));
});

test("race reference values and recording contain all four measured programs and public progress only", () => {
  assert.equal(answer(3), "14");
  const r = JSON.parse(
    readFileSync(new URL("../src/arena-recording.json", import.meta.url)),
  );
  assert.equal(new Set(r.race.map((v) => v.language)).size, 4);
  assert.ok(r.race.every((v) => v.correct && v.ms > 0 && v.kib > 0));
  assert.deepEqual(
    r.growth.map((p) => p.n),
    sizes,
  );
  for (const frame of r.battle) {
    assert.deepEqual(Object.keys(frame).sort(), [
      "guest",
      "host",
      "ms",
      "winner",
    ]);
    for (const side of [frame.host, frame.guest])
      assert.deepEqual(Object.keys(side).sort(), ["passed", "status"]);
  }
  assert.equal(r.battle.at(-1).winner, "guest");
  assert.equal(r.battle.at(-1).host.passed, 3);
  assert.equal(r.battle.at(-1).guest.passed, 5);
});
