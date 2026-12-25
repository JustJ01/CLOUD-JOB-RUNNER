// The browser submits one bounded job. The worker owns all seed generation,
// comparisons and reductions, even if the browser disconnects.
export function stressRequest(programs, seed, rounds) {
  if (!Number.isInteger(rounds) || rounds < 1 || rounds > 500)
    throw Error("Use 1–500 iterations.");
  if (!Number.isSafeInteger(seed) || seed < 0 || seed + rounds - 1 > 2147483647)
    throw Error(
      "Choose a starting seed so the last seed is at most 2147483647.",
    );
  return { ...programs, seed, rounds };
}

export const sizes = [1000, 3162, 10000, 31623, 100000];
export function estimate(points) {
  if (points.length < 3) return null;
  const ys = points.map((p) => p.ms);
  const mean = (a) => a.reduce((s, x) => s + x, 0) / a.length;
  const y0 = mean(ys);
  const variation = ys.reduce((s, y) => s + (y - y0) ** 2, 0);
  if (!variation || ys.at(-1) - ys[0] < Math.max(1, y0 * 0.12)) return null;
  const models = [
    ["O(n)", (n) => n],
    ["O(n log n)", (n) => n * Math.log(n)],
    ["O(n²)", (n) => n * n],
  ];
  const fits = models
    .map(([name, fn]) => {
      const xs = points.map((p) => fn(p.n)),
        x0 = mean(xs);
      const slope = Math.max(
        0,
        xs.reduce((s, x, i) => s + (x - x0) * (ys[i] - y0), 0) /
          xs.reduce((s, x) => s + (x - x0) ** 2, 0),
      );
      const intercept = Math.max(0, y0 - slope * x0);
      const residual = xs.reduce(
        (s, x, i) => s + (ys[i] - intercept - slope * x) ** 2,
        0,
      );
      return { name, score: 1 - residual / variation };
    })
    .sort((a, b) => b.score - a.score);
  if (fits[0].score < 0.8) return null;
  return {
    ...fits[0],
    alternative: fits[0].score - fits[1].score < 0.025 ? fits[1].name : null,
  };
}

export async function measureGrowth(solution, run, update) {
  const points = [];
  for (const n of sizes) {
    const samples = [];
    for (let i = 0; i < 3; i++) {
      update(points, n, i + 1);
      const r = await run(solution, n + "\n");
      if (r.status !== "COMPLETED")
        throw Error("N = " + n + " · " + (r.stderr || r.status));
      if (!(r.program_us > 0))
        throw Error("Timing unavailable. Rebuild the local runner images.");
      samples.push(r.program_us / 1000);
    }
    samples.sort((a, b) => a - b);
    points.push({ n, ms: samples[1], samples });
  }
  return points;
}
