import { api, wait, hasKey } from "./client.js";
import { languages } from "./samples.js";
import { createEditor } from "./editor.js";
import { validate } from "./model.js";
import { stressRequest, measureGrowth } from "./experiments.js";
import {
  answer,
  stressDefaults,
  starters,
  raceDefaults,
  growthDefault,
} from "./arena-samples.js";
import {
  score,
  intro,
  stressResult,
  track,
  node,
  chart,
  raceResult,
} from "./arena-results.js";
import recorded from "./arena-recording.json";

const $ = (id) => document.getElementById(id);
const problems = {
  stress: [
    "Find a counterexample",
    "The generator reads one integer seed and writes a test input. Both solutions get the same input. The test stops on the first disagreement.",
    "Run test",
    "One job tests up to 500 seeds in 3 minutes. Each program gets 2 seconds per input. Files can persist between iterations of the same program. Check that reduced inputs still meet your problem’s rules.",
  ],
  battle: [
    "Peak streak",
    "Read a line of integers and print the largest sum of a non-empty contiguous segment. Example · 3 -2 5 -1 gives 6.",
    "Submit",
    "Each room has five hidden tests shared by both players. The first solution to pass them all wins.",
  ],
  growth: [
    "How does runtime grow?",
    "Read one integer N on standard input. Run at five sizes from 1,000 to 100,000 and compare three candidate curves.",
    "Estimate",
    "An empirical estimate only. Interpreter startup, small samples and host load can skew the fit. Time excludes compilation and queueing.",
  ],
  race: [
    "Sum of squares",
    "Read N and print the sum of squares from 1 through N, modulo 1,000,000,007. Edit each solution before the race.",
    "Race",
    "Four jobs are submitted together. Workers determine parallelism. Each bar shows program time including startup, excluding compilation. Peak RSS is the program’s maximum resident memory. Single runs vary.",
  ],
};

export function setupArena({ replay, refresh, inspect, toast }) {
  let mode = "",
    active = false,
    file,
    editor,
    running = null,
    roomId = "",
    room = null,
    joining = false,
    polling = false,
    failed = false;
  const button = $("arena-run"),
    state = $("arena-state"),
    lang = $("arena-lang"),
    tabs = $("file-tabs");
  const defaults = {
    stress: stressDefaults,
    growth: { solution: growthDefault },
    battle: Object.fromEntries(
      Object.entries(starters).map(([language, code]) => [
        language,
        { language, code },
      ]),
    ),
    race: Object.fromEntries(
      Object.entries(raceDefaults).map(([language, code]) => [
        language,
        { language, code },
      ]),
    ),
  };
  const drafts = structuredClone(defaults);
  const picker = $("battle-problem");
  const previews = {
    peak: problems.battle[1],
    pairs:
      "Count pairs of indices i < j whose values sum to zero. Example · 2 -2 2 0 0 gives 3.",
    climb:
      "Find the length of the longest strictly increasing contiguous segment. Example · 2 2 3 5 1 gives 3.",
    random: "Create a room to draw one of the three problems.",
  };
  let chosen = "peak";
  const solutions = { peak: drafts.battle };
  const original = defaults.battle;
  function showProblem(key) {
    $("task-title").textContent = picker.selectedOptions[0].textContent;
    $("task-text").textContent = previews[key];
    if (key === chosen) return;
    save();
    chosen = key;
    defaults.battle = structuredClone(original);
    if (chosen !== "peak") {
      defaults.battle.python.code =
        "values = list(map(int, input().split()))\n# Write your solution here.";
      for (const s of Object.values(defaults.battle))
        s.code = s.code.replace(
          "Update the best segment.",
          "Write your solution here.",
        );
    }
    drafts.battle = solutions[chosen] ??= structuredClone(defaults.battle);
    setFile(file);
  }
  picker.onchange = () => showProblem(picker.value);
  if (replay) $("rounds").value = "4";
  for (const [key, v] of Object.entries(languages))
    lang.add(new Option(v.label, key));
  const save = () => {
    if (mode && editor && !replay) drafts[mode][file].code = editor.get();
  };
  const setFile = (key) => {
    file = key;
    const s = drafts[mode][key];
    lang.value = s.language;
    if (editor) editor.set(s);
    else
      editor = createEditor($("arena-editor"), s, replay, () => {
        if (!button.disabled && !running) start();
      });
    for (const el of tabs.querySelectorAll("button"))
      el.setAttribute("aria-pressed", el.dataset.file === key);
    editor.measure();
  };
  lang.onchange = () => {
    save();
    if (mode === "battle") setFile(lang.value);
    else {
      drafts[mode][file].language = lang.value;
      setFile(file);
    }
  };
  $("arena-reset").onclick = () => {
    drafts[mode][file] = { ...defaults[mode][file] };
    setFile(file);
  };
  function controls() {
    const fight = mode === "battle" && !replay;
    const blocked =
      fight &&
      roomId &&
      (!room?.ready ||
        room.winner ||
        ["QUEUED", "RUNNING"].includes(room?.[room.side]?.status));
    button.textContent = running
      ? "Stop"
      : replay
        ? "Play recording"
        : fight && !roomId
          ? "Create room"
          : problems[mode][2];
    button.disabled = Boolean(blocked || joining || (fight && running));
    lang.disabled = replay || Boolean(running);
    $("arena-reset").disabled = Boolean(running);
    for (const id of ["seed", "rounds", "race-size"])
      $(id).disabled = replay || Boolean(running);
    for (const el of document.querySelectorAll("[data-game]")) {
      el.setAttribute("aria-pressed", el.dataset.game === mode);
      el.disabled = Boolean(running);
    }
    picker.disabled = Boolean(running) || joining;
    $("new-room").disabled = Boolean(running) || joining;
  }
  function render(which) {
    mode = which;
    const [title, text, , note] = problems[mode];
    $("task-title").textContent = title;
    $("task-text").textContent = text;
    $("arena-note").textContent = note;
    $("arena-mode").textContent = replay
      ? "Recorded"
      : mode === "growth"
        ? "15 jobs"
        : mode === "battle"
          ? "5 cases"
          : "";
    $("invitation").hidden = mode !== "battle" || replay;
    $("new-room").hidden = !roomId;
    $("problem-field").hidden = Boolean(roomId);
    $("seed-label").hidden = $("round-label").hidden = mode !== "stress";
    $("race-label").hidden = mode !== "race";
    lang.hidden = mode === "race";
    $("arena-reset").hidden = replay;
    $("report-name").textContent = {
      stress: "Test report",
      battle: "Live scoreboard",
      growth: "Runtime curve",
      race: "Race results",
    }[mode];
    state.textContent = replay ? "Replay ready" : "Ready";
    tabs.replaceChildren();
    if (mode === "stress" || mode === "race") {
      for (const key of Object.keys(drafts[mode])) {
        const b = node(
          "button",
          mode === "race"
            ? languages[key].label
            : { fast: "Fast", reference: "Reference", generator: "Generator" }[
                key
              ],
        );
        b.dataset.file = key;
        b.onclick = () => {
          save();
          setFile(key);
        };
        tabs.append(b);
      }
    } else tabs.append(node("strong", "Your solution"));
    setFile(Object.keys(drafts[mode])[0]);
    if (mode === "stress") {
      intro(
        "Fast vs. reference",
        "Edit the three files or run the example. The sample fast solution mishandles negative numbers.",
      );
      $("arena-output").append(track("Generated inputs", "0 tested", 0));
    }
    if (mode === "growth") chart([], false);
    if (mode === "race")
      raceResult(initialRace(), answer(Number($("race-size").value) || 100000));
    if (mode === "battle") {
      if (!replay && !roomId) showProblem(picker.value);
      $("room-link").hidden = $("copy-room").hidden = !roomId;
      intro(
        replay ? "Replay two players" : "Two players, one problem",
        replay
          ? "Follow a recorded match through five judge cases."
          : "Create a room, then share its local link with another account.",
      );
      if (roomId && !replay) connect();
    }
    controls();
  }
  function initialRace() {
    return Object.keys(raceDefaults).map((language) => ({
      language,
      status: "Ready",
    }));
  }
  function showRoom(r) {
    if (r.key !== chosen) {
      picker.value = r.key;
      showProblem(r.key);
    }
    room = r;
    $("task-title").textContent = r.title;
    score(r);
    $("task-text").textContent =
      r.problem + " Example · " + r.example.join(" → ");
    $("room-link").value = location.href;
    $("room-link").hidden = $("copy-room").hidden = false;
    state.textContent = r.winner ? "Finished" : r.ready ? "Live" : "Waiting";
    controls();
  }
  async function connect() {
    if (joining || !hasKey() || !roomId) return;
    const id = roomId;
    joining = true;
    state.textContent = "Joining…";
    controls();
    try {
      const r = await api("/battles/" + id + "/join", {});
      if (id === roomId) showRoom(r);
    } catch (e) {
      if (id === roomId) {
        failed = true;
        state.textContent = "Unavailable";
        intro(
          "Could not join",
          e.message + " Check the link or start another room.",
        );
      }
    } finally {
      joining = false;
      controls();
    }
  }
  async function poll() {
    if (
      !active ||
      mode !== "battle" ||
      replay ||
      !roomId ||
      document.hidden ||
      !hasKey() ||
      joining ||
      failed ||
      polling ||
      room?.winner
    )
      return;
    if (!room) return connect();
    const id = roomId;
    polling = true;
    try {
      const r = await api("/battles/" + id);
      if (roomId === id && !running) showRoom(r);
    } catch {
      if (roomId === id) state.textContent = "Reconnecting…";
    } finally {
      polling = false;
    }
  }
  if (!replay) setInterval(poll, 700);
  $("new-room").onclick = () => {
    location.hash = "arena/battle";
  };
  $("copy-room").onclick = async () => {
    try {
      await navigator.clipboard.writeText($("room-link").value);
      toast("Local invite copied");
    } catch {
      $("room-link").select();
    }
  };
  async function fight() {
    if (!roomId) {
      const created = await api("/battles", { problem: picker.value });
      location.hash = "arena/battle/" + created.id;
      return;
    }
    const id = roomId;
    const ticket = await api("/battles/" + id + "/submit", drafts.battle[file]);
    if (id !== roomId) return;
    room[room.side] = { passed: 0, status: "QUEUED" };
    score(room);
    state.textContent = "Submitted";
    const link = node("button", "Inspect your submission", "btn");
    link.onclick = () => inspect(ticket.job_id);
    $("room-hint").replaceChildren(link);
    refresh();
  }
  const ensure = (task) => {
    if (task.cancelled) throw Error("Stopped");
  };
  const cancelJob = (id) => api("/jobs/" + id + "/cancel", {}).catch(() => {});
  function stop() {
    if (!running) return;
    running.cancelled = true;
    for (const id of running.jobs) cancelJob(id);
  }
  async function execute(task, source, stdin, progress) {
    ensure(task);
    const invalid = validate(source.code);
    if (invalid) throw Error(invalid);
    const { job_id: id } = await api("/jobs", {
      ...source,
      stdin,
      timeout: 10,
      memory_limit: 512,
      priority: "LOW",
    });
    task.jobs.add(id);
    try {
      for (let i = 0; i < 300; i++) {
        if (task.cancelled) {
          await cancelJob(id);
          ensure(task);
        }
        const result = await api("/jobs/" + id + "/result");
        progress?.(result.status);
        if (!["QUEUED", "RUNNING", "SCHEDULED"].includes(result.status))
          return result;
        await wait(300);
      }
      throw Error("Wait limit reached. Check job history.");
    } catch (e) {
      await cancelJob(id);
      throw e;
    } finally {
      task.jobs.delete(id);
    }
  }

  async function play(task) {
    const pause = async (ms) => {
      await wait(ms);
      ensure(task);
    };
    if (mode === "battle") {
      let prev = 0;
      for (const row of recorded.battle) {
        await pause(Math.max(120, (row.ms - prev) / 3));
        score({ ...row, side: "host", ready: true, total: 5 });
        prev = row.ms;
      }
    } else if (mode === "race") {
      const rows = initialRace();
      for (const r of rows) r.status = "Queued";
      let prev = 0;
      for (const v of recorded.race) {
        raceResult(rows, answer(100000));
        await pause(Math.max(200, (v.at - prev) / 3));
        prev = v.at;
        Object.assign(
          rows.find((r) => r.language === v.language),
          v,
          { status: "Done" },
        );
      }
      raceResult(rows, answer(100000));
    } else if (mode === "growth") {
      const points = [];
      for (const point of recorded.growth) {
        await pause(400);
        points.push(point);
        chart(points, points.length === recorded.growth.length);
      }
    } else {
      intro(
        "Comparing the sample programs",
        "Seed 42 · Reading the saved counterexample",
      );
      await pause(500);
      intro("Shortening the input", recorded.mismatch.original.input);
      await pause(750);
      stressResult(recorded.mismatch);
    }
    state.textContent = "Recorded";
  }
  async function race(task, group) {
    const n = $("race-size").valueAsNumber;
    if (!Number.isInteger(n) || n < 1 || n > 1000000)
      throw Error("Use an integer from 1 to 1,000,000.");
    const expected = answer(n),
      rows = initialRace();
    for (const r of rows) r.status = "Submitting";
    const update = () => {
      if (!task.cancelled) raceResult(rows, expected);
    };
    update();
    await Promise.all(
      rows.map(async (r) => {
        try {
          const result = await execute(
            task,
            group[r.language],
            n + "\n",
            (s) => {
              r.status = s;
              update();
            },
          );
          if (result.status !== "COMPLETED")
            throw Error(result.stderr || result.status);
          if (!(result.program_us > 0 && result.peak_kib > 0))
            throw Error("Meter unavailable. Rebuild the runner images.");
          r.ms = result.program_us / 1000;
          r.kib = result.peak_kib;
          r.correct =
            !result.output_truncated && result.stdout.trimEnd() === expected;
          r.status = "Done";
          if (!r.correct) r.message = "Received " + result.stdout.slice(0, 120);
        } catch (e) {
          r.status = "Failed";
          r.message = e.message.slice(0, 300);
        }
        update();
      }),
    );
    ensure(task);
  }
  async function runStress(task, group) {
    const rounds = $("rounds").valueAsNumber;
    const seed = $("seed").valueAsNumber;
    const request = stressRequest(group, seed, rounds);
    for (const program of Object.values(group)) {
      const invalid = validate(program.code);
      if (invalid) throw Error(invalid);
    }
    intro("Submitting stress test", "One job will run all three programs.");
    const { job_id: id } = await api("/jobs/stress", request);
    task.jobs.add(id);
    try {
      while (true) {
        if (task.cancelled) {
          await cancelJob(id);
          ensure(task);
        }
        const result = await api("/jobs/" + id + "/result");
        ensure(task);
        if (result.status === "COMPLETED" && result.stress_report) {
          stressResult(result.stress_report);
          return;
        }
        if (!["RUNNING", "QUEUED"].includes(result.status))
          throw Error(result.stderr || result.status);
        const count = result.stress_checked;
        intro(
          result.status === "QUEUED"
            ? "Queued"
            : count
              ? "Comparing solutions"
              : "Preparing programs",
          "Starting seed " +
            seed +
            " · " +
            (count
              ? "Checked through seed " + (seed + count - 1)
              : "Waiting for the first results"),
        );
        $("arena-output").append(
          track("Generated inputs", count + " of " + rounds, count / rounds),
        );
        await wait(450);
      }
    } finally {
      task.jobs.delete(id);
    }
  }
  async function start() {
    if (running) return stop();
    save();
    const task = { cancelled: false, jobs: new Set() };
    const run = (s, input) => execute(task, s, input);
    const group = structuredClone(drafts[mode]);
    running = task;
    controls();
    state.textContent = replay ? "Playing…" : "Running…";
    try {
      if (replay) return await play(task);
      if (mode === "battle") return await fight();
      if (mode === "stress") {
        await runStress(task, group);
      } else if (mode === "growth") {
        const points = await measureGrowth(
          group.solution,
          run,
          (points, n, k) => {
            ensure(task);
            chart(points, false);
            state.textContent = "N = " + n + " · " + k + "/3";
          },
        );
        ensure(task);
        chart(points, true);
      } else await race(task, group);
      state.textContent = "Finished";
    } catch (e) {
      const stopped = task.cancelled;
      stop();
      if (stopped) state.textContent = "Stopped";
      else {
        state.textContent = "Check run";
        intro("Could not finish", e.message.slice(0, 600));
        if (mode === "battle") toast(e.message);
      }
    } finally {
      running = null;
      controls();
      if (!replay) refresh();
    }
  }
  button.onclick = start;
  for (const b of document.querySelectorAll("[data-game]"))
    b.onclick = () => {
      location.hash = "arena/" + b.dataset.game;
    };
  return (visible) => {
    active = visible;
    const [, id, roomPart] = location.hash.slice(1).split("/");
    const selected = Object.hasOwn(problems, id) ? id : "stress";
    const target =
      selected === "battle" &&
      !replay &&
      /^[0-9a-f-]{36}$/i.test(roomPart || "")
        ? roomPart
        : "";
    if (!active || (mode && (mode !== selected || target !== roomId))) {
      save();
      if (
        running &&
        mode !== "battle" &&
        (mode !== "stress" || active || replay)
      )
        stop();
    }
    if (!active) return;
    if (mode !== selected || target !== roomId) {
      roomId = target;
      room = null;
      failed = false;
      $("room-hint").textContent =
        "Open the link in a private window and use the other local account.";
      render(selected);
    }
    editor.measure();
    poll();
  };
}
