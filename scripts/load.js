import http from "k6/http";
import { sleep, fail } from "k6";
import { Counter, Trend } from "k6/metrics";

const latency = new Trend("completion_ms", true);
const completed = new Counter("successful_jobs");
const count = Number(__ENV.CJR_ITERATIONS || 300);
const base = "http://127.0.0.1:8000/jobs";
export const options = {
  scenarios: { workload: {executor:"shared-iterations", vus:Number(__ENV.CJR_VUS || 8),iterations:count,maxDuration:"20m"} },
  summaryTrendStats: ["avg", "med", "p(95)", "max"],
  thresholds: { successful_jobs: ["count>=" + count], http_req_failed: ["rate==0"] },
};
export default function () {
  const params = { headers: { "Content-Type": "application/json", "X-API-Key": __ENV.CJR_API_KEY } };
  const start = Date.now();
  const r = http.post(base, JSON.stringify({ language:"python",code:"print(sum(range(10000)))" }), params);
  if (r.status !== 202) fail("submit "+r.status);
  const url=base+"/"+r.json("job_id");
  while(Date.now()-start<45000) {
    sleep(.1);
    const status=http.get(url,params).json();
    if(["QUEUED","RUNNING"].includes(status.status))continue;
    if(status.status!=="COMPLETED"||http.get(url+"/result",params).json("stdout")!=="49995000\n")fail("unexpected result");
    completed.add(1);
    latency.add(Date.now()-start);
    if (__ENV.CJR_PAUSE) sleep(Number(__ENV.CJR_PAUSE));
    return;
  }
  fail("job deadline");
}
export function handleSummary(data) {
  const read=name=>data.metrics[name]?.values || {};
  return { [__ENV.CJR_OUTPUT]: JSON.stringify({
      jobs:read("successful_jobs").count, http_failure_rate:read("http_req_failed").rate, requests:read("http_reqs").count, post_poll_p95_ms:read("http_req_duration")["p(95)"], seconds:data.state.testRunDurationMs/1000,
      throughput:read("successful_jobs").rate, total_ms:read("completion_ms")
  },null,2) };
}
