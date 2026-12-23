// Keep the live demonstration and the offline recorder on the same workload.
export const contenders = ["LOW", "MEDIUM", "HIGH"];
export function task(priority, seconds) {
  return {
    language: "python",
    code: `import time\ntime.sleep(${seconds})\nprint("${priority} task")`,
    priority,
    timeout: 5,
    memory_limit: 128,
  };
}
export function startOrder(group) {
  return group
    .slice(1)
    .filter((j) => j.started_at)
    .sort((a, b) => a.started_at.localeCompare(b.started_at))
    .map((j) => j.priority);
}
export function snapshot(group, at) {
  return group
    .filter((j) => Date.parse(j.created_at) <= at)
    .map((j) => {
      if (Date.parse(j.completed_at) <= at) return j;
      const running = Date.parse(j.started_at) <= at;
      return {
        ...j,
        status: running ? "RUNNING" : "QUEUED",
        started_at: running ? j.started_at : null,
        completed_at: null,
        exit_code: null,
      };
    });
}
