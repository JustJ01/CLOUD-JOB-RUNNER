import { api, hasKey } from "./client.js";
import evidence from "./evidence.json";

const el = (id) => document.getElementById(id);
const secs = (ms) => (ms / 1000).toFixed(2) + " s";
const state = (status) =>
  ({
    RUNNING: "active",
    COMPLETED: "done",
    FAILED: "fault",
    TIMEOUT: "fault",
  })[status] || "interrupted";
const width = 30000;

function node(tag, cls, text) {
  const item = document.createElement(tag);
  item.className = cls;
  if (text != null) item.textContent = text;
  return item;
}

function draw(rows, right, onSelect, saved) {
  const left = saved ? Math.max(0, right - width) : right - width;
  const shown = rows.filter(
    (r) => r.start <= right && (r.end ?? right) >= left,
  );
  const group = new Map();
  if (saved) for (const row of rows) group.set(row.worker, []);
  for (const r of shown) {
    if (!group.has(r.worker)) group.set(r.worker, []);
    group.get(r.worker).push(r);
  }
  const host = el("tracks");
  const selected = host.contains(document.activeElement)
    ? document.activeElement.dataset.key
    : null;
  host.replaceChildren();
  if (!group.size) {
    host.append(
      node(
        "p",
        "no-tracks",
        "No attempts in the last 30 seconds. Run a batch or explore the k6 recordings.",
      ),
    );
    return;
  }
  const axis = node("div", "lane axis");
  const marks = node("div", "marks");
  axis.append(node("span", "", "Worker"), marks);
  for (let i = 0; i <= 6; i++) {
    const s = (i - 6) * 5;
    marks.append(
      node(
        "span",
        "",
        saved
          ? ((left + width) / 1000 + s).toFixed(0) + "s"
          : s
            ? s + "s"
            : "Now",
      ),
    );
  }
  host.append(axis);
  let focus;
  for (const worker of [...group.keys()].sort()) {
    const lane = node("div", "lane"),
      track = node("div", "rail");
    lane.append(
      node("span", "worker-name", saved ? "W0" + worker : worker.slice(0, 6)),
      track,
    );
    for (const r of group.get(worker)) {
      const running = r.end === null || r.end > right;
      const status = running ? "RUNNING" : r.status;
      const start = Math.max(left, r.start);
      const end = running ? right : r.end;
      const block = node("button", "interval " + state(status));
      block.style.left = (100 * (start - left)) / width + "%";
      block.style.width = (100 * (end - start)) / width + "%";
      block.dataset.key = (r.job_id ?? r.index) + "-" + r.start;
      const label = [
        saved ? "Job " + r.index : r.job_id.slice(0, 8),
        status,
        secs(end - r.start) + (running ? " elapsed" : ""),
      ].join(" · ");
      block.title = label;
      block.setAttribute("aria-label", label);
      block.onclick = () => {
        onSelect(r.job_id);
        if (!saved) return;
        el("focus-job").textContent =
          label +
          " · W0" +
          worker +
          " · Queued " +
          secs(r.start - r.queued) +
          " · Started at " +
          secs(r.start);
      };
      if (block.dataset.key === selected) focus = block;
      track.append(block);
    }
    host.append(lane);
  }
  focus?.focus({ preventScroll: true });
}

function setupCrash() {
  const { reclaim, result } = evidence.crash;
  const marker = (100 * reclaim) / result;
  el("recovery-marker").style.left = marker + "%";
  for (const [label, t] of [
    ["Worker killed", 0],
    ["Reclaimed", reclaim],
    ["Result ready", result],
  ]) {
    const item = node("div", "", label);
    item.append(node("strong", "", t.toFixed(2) + " s"));
    el("crash-steps").append(item);
  }
  let frame;
  el("crash-play").onclick = () => {
    cancelAnimationFrame(frame);
    const start = performance.now();
    function tick() {
      const t = Math.min(result, (performance.now() - start) * 0.004);
      el("recovery-bar").style.width = (100 * t) / result + "%";
      el("crash-state").textContent =
        t.toFixed(1) +
        " s · " +
        (t < reclaim
          ? "Awaiting reclaim"
          : t < result
            ? "Running again"
            : "Completed");
      if (t < result) frame = requestAnimationFrame(tick);
    }
    tick();
  };
}

export function setupWorkers({ replay, inspect, refresh }) {
  let saved = replay,
    visible = false,
    paused = false,
    pending = false,
    timer,
    rows,
    epoch = 0;
  const cursor = el("cursor");
  setupCrash();
  function renderSaved() {
    const end = Number(cursor.value);
    el("position").textContent = secs(end);
    el("focus-job").textContent =
      "Select a bar for the job’s queue and execution times.";
    draw(rows, end, stop, true);
    el("track-summary").textContent =
      rows.filter((r) => r.end <= end).length +
      " of " +
      rows.length +
      " completed · Last 30 s of playback";
  }
  function stop() {
    clearInterval(timer);
    timer = null;
    el("replay-load").textContent = "Play";
  }
  function select(scale) {
    stop();
    const data = evidence.scales[scale];
    rows = data.spans.map(([queued, start, end, worker], i) => ({
      queued,
      start,
      end,
      worker,
      index: i + 1,
      status: "COMPLETED",
    }));
    for (const b of document.querySelectorAll("[data-scale]"))
      b.setAttribute("aria-pressed", b.dataset.scale === String(scale));
    el("track-caption").textContent =
      "Python · 8 clients · Median-throughput run " + data.run + " of 3";
    cursor.min = 0;
    cursor.max = Math.ceil(Math.max(...rows.map((r) => r.end)) / 100) * 100;
    cursor.value = width;

    const panel = el("sample-stats");
    panel.replaceChildren(
      node("p", "", "Medians from three runs of " + rows.length + " jobs each"),
    );
    const stats = node("div", "sample-grid");
    for (const [label, value] of [
      ["Jobs / second", data.rate.toFixed(2)],
      ["Execution p95", secs(data.p95)],
      ["VM CPU busy", data.cpu.toFixed(1) + "%"],
    ]) {
      const item = node("div", "", label);
      item.append(node("strong", "", value));
      stats.append(item);
    }
    panel.append(stats);
    renderSaved();
  }
  cursor.oninput = () => {
    stop();
    renderSaved();
  };
  el("replay-load").onclick = () => {
    if (timer) return stop();
    if (cursor.value === cursor.max) cursor.value = 0;
    el("replay-load").textContent = "Pause";
    timer = setInterval(() => {
      cursor.value = Number(cursor.value) + 200;
      renderSaved();
      if (cursor.value === cursor.max) stop();
    }, 200);
  };
  for (const b of document.querySelectorAll("[data-scale]"))
    b.onclick = () => select(b.dataset.scale);

  async function poll() {
    if (!visible || saved || paused || pending || document.hidden) return;
    if (!hasKey()) {
      el("tracks").replaceChildren();
      el("track-caption").textContent = "Connect to see your jobs.";
      el("track-summary").textContent = "";
      return;
    }
    pending = true;
    const turn = epoch;
    try {
      const { now, attempts } = await api("/timeline");
      if (turn !== epoch || !hasKey()) return;
      const end = Date.parse(now);
      const live = attempts.map((a) => ({
        ...a,
        start: Date.parse(a.start),
        end: a.end ? Date.parse(a.end) : null,
      }));
      draw(live, end, inspect, false);
      el("track-caption").textContent =
        "Your attempts · Last 30 seconds · Updates every second";
      el("track-summary").textContent =
        live.filter((r) => !r.end).length +
        " running · " +
        live.filter((r) => r.end >= end - width).length +
        " finished in view";
    } catch (error) {
      if (turn === epoch) el("track-caption").textContent = error.message;
    } finally {
      pending = false;
    }
  }
  function change(recorded) {
    epoch++;
    saved = recorded;
    stop();
    el("live-mode").setAttribute("aria-pressed", !saved);
    el("saved-mode").setAttribute("aria-pressed", saved);
    for (const id of ["scale-mode", "scrubber", "sample-stats"])
      el(id).hidden = !saved;
    for (const id of ["pause-live", "load-controls"]) el(id).hidden = saved;
    el("load-title").textContent = saved
      ? "Benchmark summary"
      : "Load generator";
    if (saved) return select(4);
    paused = false;
    el("pause-live").textContent = "Pause";
    el("focus-job").textContent =
      "Select a bar to open job details. Each row represents one worker process.";
    el("tracks").replaceChildren();
    el("track-summary").textContent = "";
    el("track-caption").textContent = "Loading attempts…";
    poll();
  }
  el("source-mode").hidden = replay;
  el("pause-live").onclick = () => {
    epoch++;
    paused = !paused;
    el("pause-live").textContent = paused ? "Resume" : "Pause";
    if (paused) el("track-caption").textContent = "Paused · Your attempts";
    else poll();
  };
  el("saved-mode").onclick = () => change(true);
  el("live-mode").onclick = () => change(replay);
  el("send-load").onclick = async () => {
    if (replay || saved || !hasKey()) return;
    const size = Number(el("batch-size").value);
    if (![4, 6, 8].includes(size)) return;
    const button = el("send-load"),
      progress = el("load-report");
    button.disabled = true;
    progress.textContent = "Submitting…";
    let count = 0;
    try {
      for (let i = 1; i <= size; i++) {
        const code =
          "import time\ntime.sleep(1)\nprint('Batch job " +
          i +
          " of " +
          size +
          "')";
        await api("/jobs", {
          language: "python",
          code,
          timeout: 5,
          memory_limit: 128,
          priority: "MEDIUM",
        });

        progress.textContent = ++count + " of " + size + " submitted";
      }
    } catch (error) {
      progress.textContent = count + " submitted · " + error.message;
    } finally {
      button.disabled = false;
      poll();
      refresh();
    }
  };
  const reset = () => {
    epoch++;
    el("load-report").textContent = "";
    if (!saved) change(false);
  };
  window.addEventListener("login-needed", reset);
  el("logout").addEventListener("click", () => queueMicrotask(reset));
  if (!replay) setInterval(poll, 1000);
  change(saved);
  return (active) => {
    visible = active;
    if (!visible) {
      epoch++;
      stop();
    } else poll();
  };
}
