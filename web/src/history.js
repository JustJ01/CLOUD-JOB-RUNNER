import { api, hasKey } from "./client.js";
import { filterJobs } from "./model.js";

const $ = (id) => document.getElementById(id);
const size = 10;
const filters = () => ({
  q: $("search").value.trim(),
  status: $("filter-status").value,
  language: $("filter-language").value,
  verdict: $("filter-verdict").value,
});

export function pageUrl(filter, limit, offset) {
  const params = new URLSearchParams({ limit, offset });
  for (const [key, value] of Object.entries(filter))
    if (value) params.set(key, value);
  return "/jobs?" + params;
}

export function setupHistory({ recordings, renderTable, download, toast }) {
  let page = 0,
    version = 0,
    debounce,
    exporting = false,
    canExport = false;
  function matching(f) {
    return filterJobs(recordings, f.q, f.status, f.language, f.verdict);
  }
  async function refresh() {
    if (!recordings && !hasKey()) return;
    const current = ++version,
      f = filters(),
      start = page * size;
    try {
      // One extra row enables Next without counting every matching job on every poll.
      const saved = recordings ? matching(f) : null;
      const list = saved
        ? saved.slice(start, start + size + 1)
        : await api(pageUrl(f, size + 1, start));
      if (current !== version) return;
      if (!list.length && page > 0) {
        page--;
        return refresh();
      }
      const rows = list.slice(0, size);
      renderTable("#all", rows, "No matching jobs. Try another filter.");
      $("count").textContent = rows.length
        ? start +
          1 +
          "–" +
          (start + rows.length) +
          (saved
            ? " of " + saved.length + " recordings"
            : list.length > size
              ? " · More results"
              : " · End of results")
        : "0 results";
      $("prev").disabled = page === 0;
      $("next").disabled = list.length <= size;
      canExport = rows.length > 0;
      $("export").disabled = !canExport || exporting;
    } catch (err) {
      if (current !== version) return;
      renderTable("#all", [], "Unable to load history. Try again.");
      $("count").textContent = err.message;
      canExport = false;
      $("prev").disabled = $("next").disabled = $("export").disabled = true;
    }
  }
  function change(next, delay = 0) {
    page = next;
    version++;
    clearTimeout(debounce);
    $("prev").disabled = $("next").disabled = $("export").disabled = true;
    debounce = setTimeout(refresh, delay);
  }
  $("search").oninput = () => change(0, 180);
  for (const el of document.querySelectorAll(".filters select"))
    el.onchange = () => change(0);
  $("prev").onclick = () => change(Math.max(0, page - 1));
  $("next").onclick = () => change(page + 1);
  $("export").onclick = async () => {
    const f = filters(),
      button = $("export");
    exporting = button.disabled = true;
    button.setAttribute("aria-busy", "true");
    try {
      const fields = [
        "job_id",
        "language",
        "status",
        "verdict",
        "priority",
        "timeout",
        "memory_limit",
        "retry_count",
        "exit_code",
        "created_at",
        "started_at",
        "completed_at",
      ];
      const lines = [fields.join(",")],
        seen = new Set();
      // New submissions may shift offsets. Write each original ID at most once.
      for (let offset = 0; ; offset += 100) {
        const rows = recordings
          ? matching(f)
          : await api(pageUrl(f, 100, offset));
        for (const job of rows) {
          if (seen.has(job.job_id)) continue;
          seen.add(job.job_id);
          lines.push(fields.map((k) => job[k]).join(","));
        }
        if (recordings || rows.length < 100) break;
      }
      download("job-history.csv", lines.join("\r\n"), "text/csv");
    } catch (err) {
      toast("Export failed. " + err.message);
    } finally {
      exporting = false;
      button.disabled = !canExport;
      button.removeAttribute("aria-busy");
    }
  };
  return refresh;
}
