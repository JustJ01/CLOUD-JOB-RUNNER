import { setupArena } from "./arena.js";
import { setupHistory } from "./history.js";
import { judgeReport } from "./judge.js";
import { setupWorkers } from "./workers.js";
import { createEditor } from "./editor.js";
import { languages, samples } from "./samples.js";
import {
  pending,
  validate,
  summarize,
  elapsed,
  duration,
  runtime,
  waiting,
  relative,
} from "./model.js";
import { attachAccess, editInputs, payload, resetInputs } from "./inputs.js";
import { api, jobPath, wait, stream, hasKey } from "./client.js";
import { icon, rank, langIcon } from "./icons.js";
import records from "./recordings.json";
import flow from "./flow.svg";
import raceRecording from "./race.json";
import { task, contenders, startOrder, snapshot } from "./race.js";

const $ = (selector) => document.querySelector(selector);
const $$ = (selector) => [...document.querySelectorAll(selector)];
const escape = (v) =>
  String(v ?? "").replace(
    /[&<>"']/g,
    (c) =>
      ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[
        c
      ],
  );
const title = (s) => s[0] + s.slice(1).toLowerCase();
const time = (v) => new Date(v).toLocaleTimeString("en-GB");
const stamp = (j) => new Date(j.created_at).toLocaleString();
const replay =
  document.documentElement.hasAttribute("data-replay") ||
  location.protocol === "file:" ||
  new URLSearchParams(location.search).has("replay");
const states = {
  COMPLETED: "CircleCheck",
  RUNNING: "LoaderCircle",
  QUEUED: "Clock3",
  FAILED: "CircleX",
  TIMEOUT: "Hourglass",
  CANCELLED: "Ban",
  READY: "Terminal",
};
const pill = (status) =>
  `<span class="pill ${escape(status)}">${icon(states[status] || "Clock3")}${escape(title(status))}</span>`;
const language = (key) =>
  `<span class="lang">${langIcon(key)}${escape(languages[key]?.label || key)}</span>`;
const option = (value, label) => new Option(label, value);
const dialog = $("#dialog");
const menu = $("#menu");
const store = {
  get(key) {
    try {
      return sessionStorage.getItem("cjr:" + key);
    } catch {
      return null;
    }
  },
  put(key, value) {
    try {
      sessionStorage.setItem("cjr:" + key, value);
    } catch {
      /* Private mode. */
    }
  },
};

let jobs = [],
  stats = null,
  tab = "playground",
  current = null,
  output = null;
let busy = false,
  connected = false,
  polling = false,
  everLoaded = false,
  pendingRefresh = false;
let chosen = 0,
  selectedNode = 0,
  watch = 0,
  modalJob = null,
  modalVersion = 0,
  toastTimer;
const drafts = new Map();

const editor = createEditor($("#editor"), samples[0], replay, run);
const textOutput = (result) =>
  [result?.stdout, result?.stderr].filter(Boolean).join("\n");

function toast(message) {
  clearTimeout(toastTimer);
  const t = $("#toast");
  (dialog.open ? dialog : document.body).append(t);
  t.textContent = message;
  t.hidden = false;
  toastTimer = setTimeout(() => {
    t.hidden = true;
  }, 3500);
}
async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast("Copied to clipboard");
  } catch {
    toast("Clipboard unavailable. Select and copy the text manually.");
  }
}
function show(title, html) {
  modalJob = null;
  modalVersion++;
  $("#dialog-title").textContent = title;
  $(".body").innerHTML = html;
  $(".body").scrollTop = 0;
  if (!dialog.open) dialog.showModal();
}
function setTheme(dark) {
  document.documentElement.classList.toggle("dark", dark);
  $("#theme").innerHTML = icon(dark ? "Sun" : "Moon");
  $("#theme").setAttribute("aria-pressed", String(dark));
  store.put("theme", dark ? "dark" : "light");
}
function settings() {
  for (const k of ["priority", "timeout", "memory"]) {
    $("#" + k + "-val").textContent = $("#" + k).selectedOptions[0].textContent;
  }
  $("#rank").innerHTML = rank($("#priority").value);
}
function readEditor() {
  return {
    language: $("#language").value,
    code: editor.get(),
    priority: $("#priority").value,
    timeout: Number($("#timeout").value),
    memory_limit: Number($("#memory").value),
  };
}
function displayCode(s) {
  for (const [id, value, unit] of [
    ["#memory", s.memory_limit, " MB"],
    ["#timeout", s.timeout, " s"],
  ]) {
    if (![...$(id).options].some((opt) => opt.value === String(value)))
      $(id).add(option(value, value + unit));
  }
  $("#language").value = s.language;
  $("#lang-icon").innerHTML = langIcon(s.language);
  $("#lang-name").textContent = languages[s.language].label;
  $("#filename").textContent = languages[s.language].file;
  $("#priority").value = s.priority;
  $("#timeout").value = s.timeout;
  $("#memory").value = s.memory_limit;
  settings();
  editor.set(s);
}
function selectSample(index, restoreDraft = false) {
  watch++;
  const s = samples[index];
  chosen = index;
  const draft =
    restoreDraft && drafts.has(s.language) ? drafts.get(s.language) : s;
  resetInputs(draft);
  displayCode(draft);
  if (replay) {
    const r = records[index];
    displayCode({ ...r.job, code: r.source });
    renderJob(r.job, r.result);
  } else if (!busy) renderJob(null);
}
function menuOpen(open) {
  menu.hidden = !open;
  $("#examples").setAttribute("aria-expanded", String(open));
}
function buttons() {
  $("#run").disabled = busy || !connected;
  $("#examples").disabled = busy;
  $("#language").disabled = busy;
  $("#restore").disabled = busy;
  $("#run span").textContent = busy
    ? replay
      ? "Replaying"
      : "Running"
    : replay
      ? "Replay job"
      : "Run job";
}
function connectivity(ok, reason = "") {
  connected = ok;
  const status = $("#connection");
  status.className = replay ? "recorded" : ok ? "online" : "offline";
  $("#connection span").textContent = replay
    ? "Recorded demo"
    : ok
      ? "System online"
      : "Check connection";
  status.setAttribute("aria-label", status.textContent);
  status.title = replay
    ? "Playback of seven recorded local Docker jobs"
    : ok
      ? "API, database and queue are reachable"
      : reason;
  $("#banner").hidden = ok;
  $("#banner").textContent = reason;
  buttons();
}
function renderJob(job, result = null) {
  current = job;
  output = result;
  const status = job?.status || "READY";
  const running = pending(job);
  $("#status").innerHTML = pill(status);
  $("#flow").dataset.status = status;
  $("#flow").className =
    "path" +
    (running ? " working" : "") +
    (status === "QUEUED" ? " waiting" : "");
  const stages = [
    [
      "Queue",
      job?.started_at
        ? waiting(job)
        : status === "QUEUED"
          ? "Waiting"
          : "Redis",
    ],
    [
      "Worker",
      job?.completed_at && job.started_at
        ? runtime(job)
        : status === "RUNNING"
          ? "Running"
          : "Docker",
    ],
    ["Result", job?.completed_at ? title(status) : "PostgreSQL"],
  ];
  $("#stages").innerHTML = stages
    .map(
      ([name, info], i) =>
        `<button data-stage="${i}" title="Explore ${name}">${name}<small>${escape(info)}</small></button>`,
    )
    .join("");
  $("#inspect").hidden = !job;
  if (job)
    $("#inspect").innerHTML =
      `#${escape(job.job_id.slice(0, 8))} ${icon("ArrowUpRight")}`;
  $("#copy-output").disabled = !textOutput(result);
  const out = $("#output");
  out.replaceChildren();
  if (result?.stdout) out.append(document.createTextNode(result.stdout));
  if (result?.stderr) {
    const span = document.createElement("span");
    span.className = "err";
    span.textContent =
      (result.stdout && !result.stdout.endsWith("\n") ? "\n" : "") +
      result.stderr;
    out.append(span);
  }
  if (!out.childNodes.length) {
    const messages = {
      READY: "Run a job to see its output here.",
      QUEUED: "Waiting for a worker…",
      RUNNING: "Executing in an isolated container…",
      CANCELLED: "Job cancelled.",
    };
    out.innerHTML = `<span class="placeholder">${messages[status] || (result ? "No output." : "Retrieving output…")}</span>`;
  }
  if (result?.verdict) {
    const summary = document.createElement("div");
    summary.textContent =
      (result.cases.length === 1
        ? result.verdict
        : result.cases
            .map((v, i) => "Case " + (i + 1) + " · " + v)
            .join("   ")) + "\n";
    if (result.verdict !== "Accepted") summary.className = "err";
    out.prepend(summary);
    const details = document.createElement("button");
    details.className = "case-link";
    details.textContent = "Review test cases";
    details.onclick = () => inspect(job.job_id);
    out.append(details);
  }
  out.scrollTop = 0;
  $("#foot").innerHTML = !job
    ? `<span>${icon("Container")}Docker sandbox</span><span>${icon("Ban")}Network off</span>`
    : running
      ? `<span>${icon("Clock3")}${title(status)}</span>${running && !replay ? '<button id="cancel-current">Cancel job</button>' : ""}`
      : `<span class="${job.exit_code === 0 ? "ok" : ""}">${icon(states[status] || "Clock3")}${job.exit_code == null ? title(status) : "Exit code " + job.exit_code}</span><span>${icon("Timer")}${runtime(job)}</span><span>${icon("MemoryStick")}${job.memory_limit} MB limit</span>`;
  if ($("#cancel-current"))
    $("#cancel-current").onclick = () => mutate(job, "cancel");
}
function table(rows, empty) {
  if (!rows.length)
    return `<div class="empty">${icon("Inbox")}${escape(empty)}</div>`;
  return `<table><thead><tr><th>Job ID</th><th>Language</th><th>Status</th><th>Priority</th><th>Duration</th><th>Submitted</th><th aria-label="Inspect"></th></tr></thead>
    <tbody>${rows
      .map(
        (j) => `<tr data-job="${escape(j.job_id)}">
      <td><button aria-label="Inspect job ${escape(j.job_id)}">${escape(j.job_id.slice(0, 8))}</button></td>
      <td>${language(j.language)}</td><td>${pill(j.status)}${j.verdict ? `<small class="row-verdict">${escape(j.verdict)}</small>` : ""}</td>
      <td><span class="priority">${rank(j.priority)}${escape(title(j.priority))}</span></td>
      <td class="mono">${runtime(j)}</td><td title="${escape(stamp(j))}">${replay ? time(j.created_at) : relative(j.created_at)}</td>
      <td>${icon("ChevronRight")}</td></tr>`,
      )
      .join("")}</tbody></table>`;
}
function renderTable(selector, rows, empty) {
  const el = $(selector);
  const active =
    el.contains(document.activeElement) &&
    document.activeElement.closest("[data-job]")?.dataset.job;
  const html = table(rows, empty);
  if (el.last !== html) {
    el.innerHTML = html;
    el.last = html;
    if (active)
      el.querySelector(`[data-job="${CSS.escape(active)}"] button`)?.focus({
        preventScroll: true,
      });
  }
}
let refreshHistory;
function draw() {
  renderTable(
    "#latest",
    jobs.slice(0, 5),
    everLoaded
      ? "Run your first job to start the history."
      : "Waiting for the local API…",
  );
  if (tab === "history") refreshHistory();
  if (!stats) return;
  const m = (pairs) =>
    pairs
      .map(
        ([l, v]) =>
          `<div class="metric"><span>${l}</span><b>${v.toLocaleString("en-US")}</b></div>`,
      )
      .join("");
  $("#metrics").innerHTML = m([
    ["Total jobs", stats.total_jobs],
    ["Completed", stats.completed],
    ["Failed", stats.failed],
    ["Timed out", stats.timeout],
    ["Cancelled", stats.cancelled],
    ["In progress", stats.queued + stats.running],
  ]);
  $("#system-stats").innerHTML = m([
    ["Total jobs", stats.total_jobs],
    ["Queued", stats.queued],
    ["Running", stats.running],
    [
      "Avg. runtime",
      duration(Math.round(stats.avg_completion_time_seconds * 1000)),
    ],
    ["Completed", stats.completed],
    ["In DLQ", stats.dlq],
  ]);
  $("#dead-count").textContent = stats.dlq + " total";
}
async function loadDead() {
  try {
    const dead = replay ? [] : await api("/dlq");
    renderTable(
      "#dead",
      dead.map((j) => ({ ...j, status: "FAILED", created_at: j.dlq_at })),
      "No jobs awaiting redrive.",
    );
    if (dead.length) $("#dead th:nth-child(6)").textContent = "Parked";
  } catch {
    $("#dead").textContent = "Could not load the dead-letter queue.";
  }
}
async function refresh() {
  if (replay || !hasKey()) return;
  if (polling) {
    pendingRefresh = true;
    return;
  }
  polling = true;
  try {
    const [list, counts, health] = await Promise.all([
      api("/jobs?limit=5"),
      api("/stats"),
      api("/health").catch(() => null),
    ]);
    jobs = list;
    stats = counts;
    connectivity(
      health?.status === "ok",
      "Health check failed. Check Redis and PostgreSQL. Showing the last available jobs.",
    );
    everLoaded = true;
    draw();
    if (tab === "system") await loadDead();
  } catch {
    connectivity(
      false,
      "Local API unavailable. Start Docker and run scripts/start.ps1. Reconnecting automatically.",
    );
  } finally {
    polling = false;
    if (pendingRefresh) {
      pendingRefresh = false;
      refresh();
    }
  }
}
async function follow(id) {
  const version = ++watch;
  let previous = "";
  const abort = new AbortController();
  stream(id, abort.signal, (data) => {
    if (version === watch && pending(current) && data.stdout)
      $("#output").textContent = data.stdout;
  }).catch(() => {}); // Polling still retrieves the authoritative final result.
  try {
    const deadline = Date.now() + 180000;
    while (version === watch && Date.now() < deadline) {
      const job = await api("/jobs/" + id);
      if (version !== watch) return;
      if (job.status !== previous) {
        renderJob(job);
        previous = job.status;
        refresh();
      }
      if (!pending(job)) {
        const r = await api(jobPath(job) + "/result");
        if (version === watch) renderJob(job, r);
        return;
      }
      await wait(300);
    }
    if (version === watch)
      throw Error("Still waiting. Check Job history for the latest status.");
  } finally {
    abort.abort();
  }
}
async function playback() {
  const { job, result } = records[chosen];
  const start = job.started_at,
    end = job.completed_at;

  renderJob({
    ...job,
    status: "QUEUED",
    started_at: null,
    completed_at: null,
    exit_code: null,
  });
  await wait(Math.max(380, elapsed(job.created_at, start)));
  renderJob({ ...job, status: "RUNNING", completed_at: null, exit_code: null });
  await wait(Math.max(650, elapsed(start, end)));
  renderJob(job, result);
}
async function run() {
  if (!connected || busy || dialog.open) return;
  const req = readEditor();
  const error = validate(req.code);
  if (error) return toast(error);
  if (document.body.classList.contains("expanded")) expand();
  menuOpen(false);
  busy = true;
  buttons();
  if (matchMedia("(max-width:940px)").matches)
    $(".execution").scrollIntoView({ block: "center", behavior: "smooth" });
  try {
    if (replay) await playback();
    else {
      $("#status").textContent = "Submitting…";
      Object.assign(req, payload());
      const { job_id } = await api("/jobs", req);

      renderJob({ ...req, job_id, status: "QUEUED" });
      await follow(job_id);
    }
  } catch (e) {
    renderJob(null);
    $("#output").textContent = e.message;
    toast("Check job history before trying again.");
  } finally {
    busy = false;
    buttons();
    refresh();
  }
}
async function mutate(job, action) {
  if (replay) return;
  try {
    await api(
      action === "cancel"
        ? jobPath(job) + "/cancel"
        : "/dlq/" + job.job_id + "/redrive",
      {},
    );
    toast(action === "cancel" ? "Job cancelled" : "Returned to the queue");
    if (modalJob === job.job_id) inspect(job.job_id);
    if (current?.job_id === job.job_id && !busy) await follow(job.job_id);
  } catch (e) {
    toast(e.message);
  } finally {
    refresh();
  }
}
async function inspect(id) {
  if (modalJob !== id) show("Job details", "Loading job…");
  modalJob = id;
  const version = ++modalVersion;
  try {
    const rec = replay ? records.find((r) => r.job.job_id === id) : null;
    const j = replay ? rec.job : await api("/jobs/" + id);
    const result = replay
      ? rec.result
      : pending(j)
        ? null
        : await api(jobPath(j) + "/result");
    const fetchSubmission = () =>
      replay
        ? Promise.resolve({
            ...rec.job,
            code: rec.source,
            tests: rec.tests || [],
          })
        : api(jobPath(j) + "/submission");
    // Source never enters history tables or JSON exports. Preload only for verdict details.
    const judged =
      result?.verdict && !result.hidden
        ? await fetchSubmission().catch(() => null)
        : null;
    if (version !== modalVersion || !dialog.open) return;
    const fields = [
      ...(typeof result?.oom_killed === "boolean"
        ? [["Docker OOM kill", result.oom_killed ? "Yes" : "No"]]
        : []),
      ...(j.verdict ? [["Verdict", j.verdict]] : []),
      ["Priority", title(j.priority)],
      ["Queue wait", waiting(j)],
      ["Runtime", runtime(j)],
      ...(result?.program_us != null
        ? [["Program time", (result.program_us / 1000).toFixed(3) + " ms"]]
        : []),
      ...(result?.peak_kib
        ? [["Peak RSS", (result.peak_kib / 1024).toFixed(2) + " MiB"]]
        : []),
      ["Time limit", j.timeout + " s"],
      ["Memory limit", j.memory_limit + " MB"],
      ["Retries", j.retry_count],
      ["Submitted", time(j.created_at)],
      ["Started", j.started_at ? time(j.started_at) : "—"],
      ["Finished", j.completed_at ? time(j.completed_at) : "—"],
    ];
    $(".body").innerHTML =
      `<div class="actions">${language(j.language)}${pill(j.status)}<span class="spacer"></span>${j.dlq_at ? "Dead-letter queue" : escape(new Date(j.created_at).toLocaleDateString())}</div>
      <div class="actions"><span class="mono">${escape(id)}</span><button class="icon" id="copy-id" aria-label="Copy job ID">${icon("Copy")}</button></div>
      <div class="summary">${fields.map(([k, v]) => `<div><span>${k}</span><b>${escape(v)}</b></div>`).join("")}</div>
      <h3>Output ${j.exit_code == null ? "" : "· Exit code " + j.exit_code}</h3>
      <pre>${escape(textOutput(result) || (pending(j) ? "Waiting for result…" : "No output."))}</pre>
      <div class="actions">
        <button class="btn" id="load-source">${icon("CodeXml")}Open in playground</button>
        ${!replay && pending(j) ? '<button id="cancel" class="btn">Cancel job</button>' : ""}
        ${!replay && j.dlq_at ? '<button id="redrive" class="btn">Redrive job</button>' : ""}
        <button class="btn" id="json">${icon("Download")}JSON</button>
      </div>`;
    $("#copy-id").onclick = () => copy(id);
    $("#json").onclick = () =>
      download(
        "job-" + id + ".json",
        JSON.stringify({ job: j, result }, null, 2),
        "application/json",
      );
    if (result?.hidden) {
      $(".body pre").textContent =
        "Battle inputs and outputs are hidden. " +
        result.cases.filter((v) => v === "Accepted").length +
        " of 5 cases passed.";
    }
    if (result?.stress_report?.hit) {
      const { hit, seed } = result.stress_report;
      $(".body pre").textContent = [
        "First mismatch at seed " + seed,
        "Shortest failing input found",
        hit.input,
        "Fast solution",
        hit.fast,
        "Reference",
        hit.reference,
      ].join("\n");
    }
    if (judged?.tests.length) {
      $(".body .summary").after(judgeReport(result, judged.tests));
    }
    $("#load-source").onclick = async (e) => {
      if (busy) return toast("Wait for the current run to finish.");
      const button = e.currentTarget;
      button.disabled = true;
      try {
        const request = judged ?? (await fetchSubmission());
        if (version !== modalVersion || !dialog.open) return;
        const known = samples.findIndex(
          (s) => s.language === request.language && s.code === request.code,
        );
        chosen =
          known >= 0
            ? known
            : samples.findIndex((s) => s.language === request.language);
        watch++;
        displayCode(request);
        resetInputs(request);
        renderJob(j, result);
        dialog.close();
        location.hash = "playground";
        if (pending(j)) follow(id).catch((e) => toast(e.message));
      } catch (error) {
        if (version === modalVersion)
          toast("Could not restore submission. " + error.message);
      } finally {
        button.disabled = false;
      }
    };
    if ($("#cancel")) $("#cancel").onclick = () => mutate(j, "cancel");
    if ($("#redrive"))
      $("#redrive").onclick = () => {
        if (
          confirm("Requeue this job for execution? Only redrive trusted code.")
        )
          mutate(j, "redrive");
      };
    if (pending(j))
      setTimeout(() => {
        if (modalVersion === version && dialog.open) inspect(id);
      }, 750);
  } catch (e) {
    if (version === modalVersion) $(".body").textContent = e.message;
  }
}
function download(name, data, type) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([data], { type }));
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}

const nodes = [
  [
    "Server",
    "Rust API",
    "Validate the request",
    "Axum checks the language, priority, memory and time limits. A successful submission returns a UUID immediately. The browser polls for the result so it never needs to hold an open execution request.",
    "POST /jobs  →  202 Accepted",
  ],
  [
    "Database",
    "PostgreSQL",
    "Commit before publishing",
    "One transaction stores the job and an outbox entry. If Redis is unavailable, the relay can publish the pending entry after recovery. The database owns the job status.",
    "BEGIN  →  INSERT jobs + outbox  →  COMMIT",
  ],
  [
    "Layers",
    "Redis",
    "Pick a priority lane",
    "Redis checks HIGH, MEDIUM and LOW. Once a queue head has waited 30 seconds by default, the oldest eligible job takes priority. Selection and the move to a processing list happen atomically. A running job keeps its slot even when a higher priority submission arrives.",
    "HIGH  →  MEDIUM  →  LOW",
  ],
  [
    "Cpu",
    "Worker",
    "Claim a job once",
    "A worker claims a queued row before acknowledging the message. A duplicate delivery cannot claim the same row again. Infrastructure failures can be retried and eventually go to the dead-letter queue.",
    "UPDATE jobs SET status = 'RUNNING'\\nWHERE id = $1 AND status = 'QUEUED'",
  ],
  [
    "Container",
    "Docker",
    "Isolate each program",
    "The worker creates a disposable language container with no network, a read-only root filesystem and resource limits. It stores bounded stdout, stderr and the exit code in PostgreSQL. User errors are final. Only run trusted code on this development stack.",
    "--network none  --read-only  --cap-drop ALL\\n--pids-limit 64  --cpus 1",
  ],
];
function node(index) {
  selectedNode = index;
  $("#nodes").innerHTML = nodes
    .map(
      ([ic, name], i) =>
        `${i ? icon("ArrowRight") : ""}<button data-node="${i}" aria-pressed="${i === index}">${icon(ic)}${name}</button>`,
    )
    .join("");
  const [, , heading, description, example] = nodes[index];
  $("#explainer").innerHTML =
    `<h2>${heading}</h2><p>${description}</p><pre>${escape(example)}</pre>`;
}
function guide() {
  show(
    "Demo guide",
    `<h3>1. Follow one program</h3>
  <p>${replay ? "This offline view replays seven real Docker runs. Choose a recorded example and press Replay job. The animation slows short stages for clarity. Editing and submission require the local stack." : "Change the number in fibonacci(10), then press Run job or Ctrl + Enter. Follow the code from the Redis queue to Docker and inspect the output."}</p>
  <h3>2. Show a controlled failure</h3>
  <p>Choose Runtime error or Timeout from Examples. Inspect the job ID to compare its exit code, wait time, runtime and retry count. User errors do not enter the dead-letter queue.</p>
  <p>Choose Judge a wrong answer. Open the output ID to compare the expected and actual values. In live mode, remove abs() and run the same cases again.</p>
  <h3>3. Explain the architecture</h3>
  <p>${replay ? "Replay Priority race to see why high priority starts before low priority. Job history shows the seven individual examples." : "Pick Priority race from Examples. A short job occupies the worker while three priorities line up. Watch which job starts first."} Open System to explore each service.</p>
  <h3>4. Find the bug and challenge a friend</h3>
  <p>Open Arena. Start with Break my code, compare the two answers, then try Code battles. For live rooms use a second local browser profile signed in as guest. The recorded versions work offline.</p>
  <h3>5. Compare worker counts</h3>
  <p>Open Workers. Compare 1, 2 and 4 workers in the k6 recordings, select a bar and replay the measured worker crash. Live mode also lets you submit a batch using your own quota.</p>
  <div class="actions"><a class="btn primary" id="learn" href="#system">Explore system ${icon("ArrowRight")}</a><a class="btn" id="past" href="#history">Job history</a></div>`,
  );
  $("#learn").onclick = $("#past").onclick = () => dialog.close();
}
function navigate() {
  const route = location.hash.slice(1).split("/")[0];
  tab = ["arena", "history", "workers", "system"].includes(route)
    ? route
    : "playground";
  for (const name of ["playground", "arena", "history", "workers", "system"])
    $("#" + name).hidden = tab !== name;
  $$("nav a").forEach((link) => {
    if (link.hash === "#" + tab) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  });
  workerView(tab === "workers");
  arenaView(tab === "arena");
  if (tab === "history") refreshHistory();
  document.title = "Cloud Job Runner · " + $("nav a[aria-current]").textContent;
  menuOpen(false);
  if (document.body.classList.contains("expanded")) expand();
  if (tab === "system") {
    node(selectedNode);
    loadDead();
  }
  if (tab === "playground") editor.measure();
  window.scrollTo(0, 0);
}
function expand() {
  const wide = document.body.classList.toggle("expanded");
  $("#expand").innerHTML = icon(wide ? "Minimize2" : "Maximize2");
  $("#expand").title = wide ? "Restore layout" : "Expand editor";
  $("#expand").setAttribute("aria-label", $("#expand").title);
  editor.measure();
  editor.focus();
}

// Occupy a single local worker, then submit LOW first and HIGH last.
// Report the actual observed start order, even with a different worker count.
async function race() {
  if (busy || !connected) return;
  show(
    "Priority race",
    `<p>${replay ? "Replay four recorded Python jobs." : "Run four small Python jobs."} A two-second task occupies one worker while low, medium and high priority jobs enter the queue, in that order. Existing jobs or multiple workers can change the result.</p>
    <button id="begin-race" class="btn primary">${icon("Play")}${replay ? "Replay race" : "Start four jobs"}</button>`,
  );
  $("#begin-race").onclick = async () => {
    busy = true;
    buttons();
    const version = modalVersion,
      group = [];
    const update = () => {
      if (!dialog.open || version !== modalVersion) return;
      const order = startOrder(group).map(title);
      $(".body").innerHTML =
        `<p>Submitted in order: Low → Medium → High</p>${group.map((j, i) => `<div class="race-line"><span>${i ? title(j.priority) : "First task"}</span><span class="mono">${j.job_id.slice(0, 8)}</span>${pill(j.status)}</div>`).join("")}<h3>Observed start order</h3><p>${order.join(" → ") || "Waiting for the first task…"}</p>`;
    };
    const submit = async (priority, seconds) => {
      const req = task(priority, seconds);
      const accepted = await api("/jobs", req);

      group.push({ ...req, ...accepted });
      update();
      refresh();
    };
    const sync = async () => {
      const rows = await Promise.all(group.map((j) => api(jobPath(j))));
      group.splice(0, group.length, ...rows);
      update();
    };
    try {
      if (replay) {
        const start = performance.now(),
          origin = Date.parse(raceRecording[0].created_at);
        do {
          const at = origin + performance.now() - start;
          group.splice(0, group.length, ...snapshot(raceRecording, at));
          update();
          if (group.length === raceRecording.length && !group.some(pending))
            break;
          await wait(125);
        } while (dialog.open && version === modalVersion);
        return;
      }
      $(".body").textContent = "Submitting the first job…";
      await submit("MEDIUM", 2);
      const deadline = Date.now() + 60000;
      while (group[0].status === "QUEUED" && Date.now() < deadline) {
        await wait(150);
        await sync();
      }
      if (group[0].status !== "RUNNING")
        throw Error(
          "No running worker observed. Try again when the queue is idle.",
        );
      for (const p of contenders) await submit(p, 0.35);
      while (group.some(pending) && Date.now() < deadline) {
        await wait(320);
        await sync();
      }
      if (group.some(pending))
        throw Error("See Job history for remaining jobs.");
    } catch (e) {
      toast(e.message);
    } finally {
      busy = false;
      buttons();
      refresh();
    }
  };
}
let workerView, arenaView;
function init() {
  arenaView = setupArena({ replay, refresh, inspect, toast });
  workerView = setupWorkers({ replay, inspect, refresh });
  refreshHistory = setupHistory({
    recordings: replay ? records.map((r) => r.job) : null,
    renderTable,
    download,
    toast,
  });
  $$("[data-icon]").forEach((el) => {
    el.outerHTML = icon(el.dataset.icon, el.className);
  });
  setTheme(store.get("theme") === "dark");
  $("#flow").innerHTML = flow;
  for (const [key, { label }] of Object.entries(languages)) {
    $("#language").add(option(key, label));
    $("#filter-language").add(option(key, label));
  }
  for (let i = 1; i <= 10; i++) $("#timeout").add(option(i, i + " s"));
  for (const mb of [64, 128, 256, 384, 512])
    $("#memory").add(option(mb, mb + " MB"));
  for (const status of Object.keys(states).filter((s) => s !== "READY"))
    $("#filter-status").add(option(status, title(status)));
  $("#filter-status").add(option("DLQ", "Dead-lettered"));
  menu.innerHTML =
    samples
      .map(
        (s, i) =>
          `<button data-sample="${i}">${langIcon(s.language)}${escape(s.name)}<small>${languages[s.language].label}</small></button>`,
      )
      .join("") +
    `<button id="race">${icon("ListOrdered")}Priority race<small>4 jobs</small></button>`;
  $("#mode").textContent = replay
    ? "Recorded locally · Offline replay"
    : "Local Docker · Redis · PostgreSQL";
  $("#run kbd").textContent = /Mac/i.test(navigator.platform)
    ? "⌘ ↵"
    : "Ctrl ↵";
  $("#run").onclick = run;
  $("#theme").onclick = () =>
    setTheme(!document.documentElement.classList.contains("dark"));
  $("#help").onclick = $("#guide").onclick = guide;
  $("#close").onclick = () => dialog.close();
  dialog.onclose = () => {
    modalVersion++;
    modalJob = null;
    $("#toast").hidden = true;
  };
  dialog.onclick = (e) => {
    const r = dialog.getBoundingClientRect();
    if (
      e.target === dialog &&
      (e.clientX < r.left ||
        e.clientX > r.right ||
        e.clientY < r.top ||
        e.clientY > r.bottom)
    )
      dialog.close();
  };
  $("#examples").onclick = () => {
    menuOpen(menu.hidden);
    if (!menu.hidden) menu.querySelector("button").focus();
  };
  $("#restore").onclick = () => {
    selectSample(chosen);
    toast("Example restored");
  };
  $("#expand").onclick = expand;
  $("#copy-code").onclick = () => copy(editor.get());
  $("#copy-output").onclick = () => copy(textOutput(output));
  $("#inspect").onclick = () => current && inspect(current.job_id);
  $("#language").onchange = (e) => {
    const old = samples[chosen].language;
    if (!replay)
      drafts.set(old, { ...readEditor(), ...payload(), language: old });
    selectSample(
      samples.findIndex((s) => s.language === e.target.value),
      true,
    );
  };
  $$(".settings select").forEach((el) => {
    el.disabled = replay;
    el.onchange = settings;
  });
  $("#restore").hidden = replay;
  document.addEventListener("click", (e) => {
    const el = e.target.closest("button,[data-job]");
    if (!e.target.closest(".examples")) menuOpen(false);
    if (!el) return;
    if (el.hasAttribute("data-sample")) {
      menuOpen(false);
      selectSample(Number(el.dataset.sample));
      $("#examples").focus();
    }
    if (el.id === "race") {
      menuOpen(false);
      race();
    }
    const row = el.closest("[data-job]");
    if (row) inspect(row.dataset.job);
    if (el.dataset.node !== undefined) {
      node(Number(el.dataset.node));
      $('#nodes [aria-pressed="true"]').focus({ preventScroll: true });
    }
    if (el.dataset.stage !== undefined) {
      const [, label, heading, desc, code] =
        nodes[[2, 3, 1][Number(el.dataset.stage)]];
      show(
        label,
        `<h3>${heading}</h3><p>${desc}</p><pre>${escape(code)}</pre><a class="btn" href="#system" id="see-node">Explore system ${icon("ArrowRight")}</a>`,
      );
      $("#see-node").onclick = () => {
        selectedNode = [2, 3, 1][Number(el.dataset.stage)];
        dialog.close();
      };
    }
  });
  document.addEventListener("keydown", (e) => {
    if (dialog.open) return;
    if (e.key === "Escape") {
      if (!menu.hidden) {
        menuOpen(false);
        $("#examples").focus();
      } else if (document.body.classList.contains("expanded")) expand();
    }
    if (
      (e.ctrlKey || e.metaKey) &&
      e.key === "Enter" &&
      !e.defaultPrevented &&
      tab === "playground"
    ) {
      e.preventDefault();
      run();
    }
  });
  window.addEventListener("hashchange", navigate);
  if (replay) {
    jobs = records.map((r) => r.job);
    stats = summarize(jobs);
    everLoaded = true;
    connectivity(true);
  } else {
    attachAccess(refresh);
    $("#inputs").hidden = false;
    $("#inputs").onclick = () => editInputs(show, dialog);
    buttons();
    refresh();
    setInterval(() => {
      if (!document.hidden) refresh();
    }, 3000);
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) refresh();
    });
  }
  selectSample(0);
  navigate();
  draw();
}
init();
