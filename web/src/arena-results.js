import { estimate } from "./experiments.js";
import { languages } from "./samples.js";
const out = () => document.getElementById("arena-output");
export function node(tag, text, cls = "") {
  const e = document.createElement(tag);
  e.className = cls;
  e.textContent = text;
  return e;
}
export function intro(title, body) {
  out().replaceChildren(node("h3", title), node("p", body));
}
export function track(title, caption, fraction, cls = "") {
  const row = node("div", "", "lab-track " + cls);
  const head = node("div", "", "lab-track-title");
  head.append(node("strong", title), node("span", caption));
  const rail = node("div", "", "lab-rail"),
    bar = node("div", "", "lab-fill");
  bar.style.width = Math.max(0, Math.min(100, 100 * fraction)) + "%";
  rail.append(bar);
  row.append(head, rail);
  return row;
}
export function stressResult(data) {
  const { hit, original, checked, attempts, seed } = data;
  if (!hit)
    return intro(
      "All " + checked + " inputs matched",
      "Both programs returned the same output on these inputs. Try another starting seed.",
    );
  intro(
    "Counterexample found",
    "Seed " +
      seed +
      " · " +
      checked +
      " generated · " +
      attempts +
      " shorter inputs tried",
  );
  const block = (label, value) => {
    const wrap = node("div", "", "result-block");
    wrap.append(node("small", label), node("pre", value || "(empty)"));
    return wrap;
  };
  const pair = node("div", "", "result-pair");
  pair.append(
    block("Fast solution", hit.fast),
    block("Reference", hit.reference),
  );
  out().append(block("Shortest failing input found", hit.input), pair);
  if (original.input !== hit.input) {
    const details = node("details", "");
    details.append(
      node("summary", "Original failing input"),
      node("pre", original.input),
    );
    out().append(details);
  }
  const copy = node("button", "Copy failing input", "btn");
  copy.onclick = async () => {
    try {
      await navigator.clipboard.writeText(hit.input);
      copy.textContent = "Copied";
    } catch {
      copy.textContent = "Select the input above to copy";
    }
  };
  const battle = node("a", "Try code battles →", "btn");
  battle.href = "#arena/battle";
  const actions = node("div", "", "actions");
  actions.append(copy, battle);
  out().append(actions);
}

export function score(room) {
  const { winner, side, ready, total } = room;
  const them = side === "host" ? "guest" : "host";
  const mine = room[side],
    other = room[them];
  const title = winner
    ? winner === side
      ? "You won"
      : "Opponent won"
    : ready
      ? "Race in progress"
      : "Waiting for a second player";
  intro(
    title,
    "First to pass all " +
      total +
      " tests wins. The other player sees only progress and verdicts.",
  );
  const lane = (label, p) =>
    track(
      label,
      p.status + " · " + p.passed + "/" + total + " passed",
      p.passed / total,
    );
  out().append(
    lane("You", mine),
    ready ? lane("Opponent", other) : track("Opponent", "Waiting", 0),
  );
}

export function raceResult(results, expected) {
  const valid = results.filter((r) => r.correct);
  const max = Math.max(0.001, ...valid.map((r) => r.ms));
  const best = valid.sort((a, b) => a.ms - b.ms)[0];
  const done = results.every(
    (r) => r.status === "Done" || r.status === "Failed",
  );
  intro(
    done && best
      ? languages[best.language].label + " had the fastest correct run"
      : "Four languages · One input",
    "Expected output " + expected + " · Program time and peak RSS",
  );
  for (const r of results) {
    let info = r.status;
    if (r.status === "Done")
      info =
        (r.correct ? "" : "Wrong answer · ") +
        r.ms.toFixed(3) +
        " ms · " +
        (r.kib / 1024).toFixed(2) +
        " MiB";
    const lane = track(
      languages[r.language].label,
      info,
      r.correct ? r.ms / max : 0,
      r === best ? "best" : "",
    );
    if (r.message) lane.append(node("pre", r.message));
    out().append(lane);
  }
}

export function chart(points, done) {
  const fit = done ? estimate(points) : null;
  const title = done
    ? fit
      ? "Estimate · " + fit.name
      : "Estimate inconclusive"
    : "Measuring input growth";
  const message = !done
    ? "Three runs at each size. Plotting medians."
    : !fit
      ? "The signal is too noisy or flat to classify."
      : fit.alternative
        ? "Also close to " +
          fit.alternative +
          ". These samples do not distinguish the curves reliably."
        : "Closest of the linear, n log n and quadratic curves.";
  intro(title, message);
  if (!points.length) return;
  const max = Math.max(...points.map((p) => p.ms)) * 1.08;
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 410 184");
  svg.setAttribute(
    "aria-label",
    "Median program time versus input size, logarithmic N axis",
  );
  svg.setAttribute("role", "img");
  const draw = (tag, attrs, label) => {
    const e = document.createElementNS(svg.namespaceURI, tag);
    for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, String(v));
    if (label) e.textContent = label;
    svg.append(e);
  };
  for (let i = 0; i <= 3; i++) {
    const y = 150 - 43 * i;
    draw("line", { x1: 52, x2: 386, y1: y, y2: y, stroke: "var(--line)" });
    draw(
      "text",
      { x: 45, y: y + 4, "text-anchor": "end" },
      ((max * i) / 3).toFixed(1),
    );
  }
  draw("text", { x: 9, y: 12 }, "ms");
  const dots = points.map((p) => [
    52 + 167 * (Math.log10(p.n) - 3),
    150 - (129 * p.ms) / max,
  ]);
  draw("polyline", {
    points: dots.map((p) => p.join(",")).join(" "),
    fill: "none",
    stroke: "var(--accent)",
    "stroke-width": 2.5,
  });
  dots.forEach(([cx, cy], i) => {
    draw("circle", { cx, cy, r: 4, fill: "var(--accent)" });
    draw(
      "text",
      { x: cx, y: 173, "text-anchor": "middle" },
      points[i].n.toLocaleString("en-US"),
    );
  });
  out().append(svg, node("small", "Input size N · log scale"));
  const data = node("div", "", "point-grid");
  for (const p of points) {
    const label = node("div", "N = " + p.n.toLocaleString("en-US"));
    label.append(node("strong", p.ms.toFixed(2) + " ms"));
    label.title = p.samples.map((v) => v.toFixed(3) + " ms").join(" · ");
    data.append(label);
  }
  out().append(data);
}
