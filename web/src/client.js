// API credentials stay in this browser tab and never enter URLs or recordings.
export const hasKey = () => !!sessionStorage.getItem("cjr:key");
export function setKey(token) {
  if (token) sessionStorage.setItem("cjr:key", token);
  else sessionStorage.removeItem("cjr:key");
}
function auth() {
  return { "X-API-Key": sessionStorage.getItem("cjr:key") || "" };
}
export async function api(path, body) {
  const headers = auth();
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if ((path === "/jobs" || path === "/jobs/stress") && body)
    headers["Idempotency-Key"] = crypto.randomUUID();
  const result = await fetch(path, {
    headers,
    ...(body !== undefined && { method: "POST", body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(8500),
    cache: "no-store",
  });
  if (result.status === 401) {
    setKey("");
    window.dispatchEvent(new Event("login-needed"));
  }
  const data = await result.json().catch(() => null);
  if (!result.ok || !data)
    throw Error(
      data?.error || "Local API unavailable (HTTP " + result.status + ")",
    );
  return data;
}
// fetch allows X-API-Key, unlike the browser's EventSource constructor.
export async function stream(id, signal, onOutput) {
  const response = await fetch("/jobs/" + id + "/events", {
    signal,
    headers: auth(),
    cache: "no-store",
  });
  if (!response.ok || !response.body) return;
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let buffer = "";
  while (!signal.aborted) {
    const { value, done } = await reader.read();
    if (done) break;
    const frames = (buffer + value).split("\n\n");
    buffer = frames.pop();
    for (const frame of frames) {
      const line = frame.split("\n").find((s) => s.startsWith("data:"));
      if (line) onOutput(JSON.parse(line.slice(5)));
    }
  }
}
export const jobPath = (job) => "/jobs/" + encodeURIComponent(job.job_id);
export const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
