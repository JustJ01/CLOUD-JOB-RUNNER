// Each round generates one input and launches at most two solutions.
export const MAX_ROUNDS = 10;
export const MAX_SHRINK = 4;
const bytes = (text) => new TextEncoder().encode(text).length;
const normalized = (text) =>
  text.replaceAll("\r\n", "\n").replace(/\p{White_Space}+$/u, "");

export function reductions(input) {
  const trimmed = input.trimEnd();
  const nl = input.endsWith("\n") ? "\n" : "";
  const lines = trimmed.split("\n"),
    tokens = trimmed.split(/\s+/);
  const candidates = new Set();
  const add = (s) => {
    if (s.length && bytes(s + nl) < bytes(input)) candidates.add(s + nl);
  };
  if (
    tokens.length > 1 &&
    /^\d+$/.test(tokens[0]) &&
    Number(tokens[0]) === tokens.length - 1
  ) {
    const items = tokens.slice(1),
      half = Math.ceil(items.length / 2);
    for (const part of [
      items.slice(0, half),
      items.slice(half),
      items.slice(1),
      items.slice(0, -1),
    ]) {
      if (part.length) add(part.length + "\n" + part.join(" "));
    }
  }
  if (lines.length > 1) {
    add(lines.slice(0, Math.ceil(lines.length / 2)).join("\n"));
    add(lines.slice(1).join("\n"));
  }
  if (/^-?\d+$/.test(trimmed)) {
    for (const n of ["0", "1", "-1", String(Math.trunc(Number(trimmed) / 2))])
      if (/^-?\d+$/.test(n)) add(n);
  } else if (tokens.length > 1) {
    add(tokens.slice(0, Math.ceil(tokens.length / 2)).join(" "));
    add(tokens.slice(-1).join(" "));
  }
  return [...candidates];
}

export async function stress(
  { generator, fast, reference, rounds, seed },
  run,
  update,
) {
  if (!Number.isInteger(rounds) || rounds < 1 || rounds > MAX_ROUNDS)
    throw Error("Use 1–10 iterations.");
  if (!Number.isSafeInteger(seed) || seed < 0 || seed > 2147483600)
    throw Error("Use an integer seed from 0 to 2147483600.");
  let checked = 0;
  async function compare(input, shrinking = false) {
    const pair = await Promise.all([run(fast, input), run(reference, input)]);
    for (const [i, result] of pair.entries()) {
      if (result.status !== "COMPLETED" || result.output_truncated) {
        if (shrinking) return null;
        throw Error(
          (i ? "Reference" : "Fast solution") +
            " · " +
            (result.output_truncated
              ? "Output exceeded 64 KiB"
              : result.stderr || result.status),
        );
      }
    }
    const [a, b] = pair.map((r) => r.stdout ?? "");
    return normalized(a) === normalized(b)
      ? null
      : { input, fast: a, reference: b };
  }
  for (let i = 0; i < rounds; i++) {
    update({ i, phase: "Generating", seed: seed + i });
    const generated = await run(generator, String(seed + i) + "\n");
    if (
      generated.status !== "COMPLETED" ||
      generated.output_truncated ||
      bytes(generated.stdout ?? "") > 65536
    )
      throw Error(
        "Generator failed or produced too much input. " +
          (generated.stderr || ""),
      );
    const input = generated.stdout ?? "";
    update({ i, phase: "Comparing", seed: seed + i });
    let hit = await compare(input);
    checked++;
    if (!hit) continue;
    const original = hit;
    let attempts = 0;
    const seen = new Set([input]);
    while (attempts < MAX_SHRINK) {
      const next = reductions(hit.input).find((s) => !seen.has(s));
      if (next === undefined) break;
      seen.add(next);
      update({
        i,
        phase: "Trying shorter input",
        attempt: ++attempts,
        seed: seed + i,
      });
      const smaller = await compare(next, true);
      if (smaller) hit = smaller;
    }
    return { checked, seed: seed + i, attempts, original, hit };
  }
  return { checked, hit: null };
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
