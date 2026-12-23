import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  estimate,
  measureGrowth,
  stress,
  reductions,
  sizes,
  MAX_SHRINK,
} from "../src/experiments.js";
import { answer } from "../src/arena-samples.js";

const options = {
  fast: "f",
  reference: "r",
  generator: "g",
  seed: 42,
  rounds: 3,
};
const ok = (stdout) => ({ status: "COMPLETED", stdout });
const noop = () => {};

test("stress bounds rounds, passes successive seeds and runs at most two programs together", async () => {
  let inFlight = 0,
    peak = 0;
  const seeds = [];
  const result = await stress(
    options,
    async (name, input) => {
      inFlight++;
      peak = Math.max(peak, inFlight);
      if (name === "g") seeds.push(input);
      await Promise.resolve();
      inFlight--;
      return ok(name === "g" ? "-15" : name === "f" ? "1\r\n" : "1");
    },
    noop,
  );
  assert.deepEqual(seeds, ["42\n", "43\n", "44\n"]);
  assert.equal(peak, 2);
  assert.equal(result.checked, 3);
  assert.equal(result.hit, null);
  for (const rounds of [0, 11, 2.2, NaN])
    await assert.rejects(
      stress({ ...options, rounds }, noop, noop),
      /iterations/,
    );
});

test("minimization keeps a real mismatch, rejects broken reductions and stops at first failing seed", async () => {
  const results = await stress(
    options,
    async (name, input) => {
      if (name === "g") return ok("-126\n");
      if (input.trim() === "0") return { status: "FAILED" };
      return ok(String(name === "f" ? Math.abs(Number(input)) : Number(input)));
    },
    noop,
  );
  assert.equal(results.hit.input, "-1\n");
  assert.equal(results.checked, 1);
  assert.ok(results.attempts <= MAX_SHRINK);
  assert.ok(reductions("4\n3 2 1 0\n").includes("2\n3 2\n"));
});

test("generator failures and truncated comparisons cannot appear as valid output", async () => {
  await assert.rejects(
    stress(options, async () => ({ status: "TIMEOUT" }), noop),
    /Generator/,
  );
  await assert.rejects(
    stress(
      options,
      async (kind) => ({ ...ok("1"), output_truncated: kind === "f" }),
      noop,
    ),
    /64 KiB/,
  );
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
