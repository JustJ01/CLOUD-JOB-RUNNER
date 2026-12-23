# Local operation and isolation

## First run and identity

1. Start Docker Desktop with Linux containers. Run `./scripts/start.ps1` from the project root. Use `-Quick` only after the images have been built with the current code. Add `-Observe` to include telemetry.
2. Open [the console](http://localhost:8080). In the private file `.local/api-keys` copy **only the value after** `demo=`. The second account is `guest`. Each has an independent history and quotas. The console keeps the key in tab session storage until sign-out or tab closure. Never put keys in a URL, screenshot, repository or shared demo.
3. Submit a job, sign out and use the guest key. No demo job should appear. The API returns 404 when a different owner requests an ID, including events and cancellation.
4. Run `./scripts/stop.ps1` when finished. The database volume survives. On Linux use `sh scripts/init-keys.sh` and `make up`.

The startup scripts generate two 256-bit random keys on first use. The API reads a mounted file of `name=key` lines once at startup. Use an opaque account ID and separate random keys of at least 32 ASCII characters. Multiple keys can map to the same ID for rotation. Restart or recreate the API after changes. Protect the containing directory. The local folder is excluded from Git and the Docker build context. On synced folders, consider keeping the actual key file outside the sync root and setting `CJR_KEYS_FILE`. Existing jobs without an owner are reserved under `legacy` and remain in PostgreSQL. No account automatically inherits that history.

## Search and reopen a submission

**Job history** searches the signed-in account across all pages. Combine a job ID fragment with a language, execution status or judge verdict. For example, `GET /jobs?language=python&status=COMPLETED&verdict=Wrong%20Answer&limit=10&offset=0` returns programs that exited successfully but failed a comparison. Results are newest first. **Export CSV** walks through the matching metadata, omitting source, inputs and outputs. A busy queue can change between pages.

Open a job and choose **Open in playground** to retrieve its submission, including source, stdin or test cases, priority, time and memory limits. `GET /jobs/{id}/submission` requires the owner’s API key and sends `Cache-Control: private, no-store`. Another account receives 404. Running the restored program creates a new job. The original result stays in history. Source held in an external artifact store may expire independently of the metadata.

## Runner results and retries

Each [language runner](runners/) emits a JSON record on stdout. For example, a successful program printing `42` can produce the following record.

```json
{"runner_status":"success","compilation_failed":false,"user_exit_code":0,"stdout":"42\n","stderr":"","execution_time_ms":90,"metadata":{"language":"python"}}
```

The worker and optional Batch executor use the same [result classifier](libs/execution/src/lib.rs). Runner status reflects whether the wrapper worked. A successful wrapper can still report compilation failure or an unsuccessful program exit. Duration comes from Linux uptime. The classifier also handles legacy unstructured output.

| Outcome | Handling |
|---|---|
| Invalid submission | The API rejects the request before creating a job. |
| Successful run | `COMPLETED`. The judge compares the output separately. |
| Compilation failure or nonzero program exit | `FAILED`. No automatic retry for the program error. |
| Local execution timeout | `TIMEOUT`. A judged case receives TLE. |
| Docker-confirmed out-of-memory kill during judging | `FAILED` and MLE. No automatic retry. |
| Retryable runner or infrastructure failure | Local workers requeue through the outbox up to `MAX_RETRIES`, then mark the failure for the DLQ. Batch uses its configured retry strategy. |
| Lost worker | The reaper can reclaim a stale attempt. The database generation prevents a late result from overwriting the current attempt. |

See [the local test instructions](README.md#verification) and [the recovery measurement](benchmarks/README.md#crash-recovery).

## Admission and recovery

- A Redis fixed window allows 60 submissions or redrives and 1,200 other authenticated requests per owner per UTC minute. `SUBMISSIONS_PER_MINUTE` and `REQUESTS_PER_MINUTE` control these budgets. Redis outages use a separate PostgreSQL window so the transactional outbox still accepts work. Switching backends can allow a second window of requests.
- `MAX_ACTIVE_JOBS` defaults to eight outstanding jobs per user, including queued jobs. A per-user PostgreSQL transaction lock serializes admission across API replicas. A Redis script reconciles the active count from PostgreSQL and reserves a slot. Cancellation, completion and rollback are reflected on the next admission. HTTP 429 means a budget is exhausted.
- Use a fresh `Idempotency-Key` per logical submission and reuse it for transport retries. The same owner and normalized body return the original 202 response. A different body returns 409. Keys are scoped to users and retained with their job rows.
- Redis normally checks HIGH, MEDIUM, LOW. At `PRIORITY_AGING_SECONDS` (30 by default), the oldest eligible lane head goes first. The scheduler cannot interrupt a running job. The worker's database claim generation prevents a stale attempt from publishing a final result after cancellation or requeue.
- `WARM_POOL=1` prestarts one 256 MB Python runner per worker. A job consumes that container exactly once. Other languages, other limits and misses use cold launches. Each test runs separately. Local workers retain access to a Docker daemon.

## Worker timeline

`GET /timeline` joins local attempts to jobs owned by the signed-in account. Each worker process has a random identifier. A restart creates a new row on the chart. **Live** shows the last 30 seconds, up to 180 attempts. The bars represent time held by a worker, including startup and completion. Recovery closes the interrupted attempt when the reaper notices it. A period with no visible attempts can also mean another account is using the worker. The live clock uses the database’s wall time. The benchmark records Linux uptime separately.

**Run batch** submits fixed one-second Python programs, stopping at the first failed submission. The API applies regular quotas. **k6 recordings** shows anonymized timings from the median-throughput trial for each worker count. The summary metrics use the median of each metric across three runs. The crash control replays a measured failure. Only the separate lab script can stop a worker.

## Mini judge and live stdout

Use **Input & tests** in the editor. Enter stdin for a single run, or enable **Check expected output** and add up to eight cases. Try `print(int(input()) * 2)` with input `21` and expected output `42`. Change the expected value to `43` to demonstrate Wrong Answer. The API accepts either `stdin` or `tests`, with 64 KiB per input or expected output. The result contains `verdict` and an ordered `cases` array. Judging stops on the first failure. Output comparison normalizes CRLF and trims trailing whitespace. The last executed case supplies stdout and stderr. Choose **Review test cases** for a case-by-case summary. Wrong Answer shows the first differing line and column after normalization, counted in Unicode code points. Cases following a failure are marked Skipped. A successful program can have status COMPLETED and verdict Wrong Answer.

TLE uses the per-case timeout plus a two-second Docker/startup allowance. Local judged cases retain their container until the worker inspects Docker’s `State.OOMKilled` flag. Only a confirmed kill produces MLE. A deliberate exit 137 or a handled memory allocation failure can produce Runtime Error. `oom_killed` in the result refers to the final case and is absent or null when inspection was unavailable. Judged cases bypass the warm pool. If you forcibly kill a worker mid-case, check for a leftover container with `docker ps -a --filter label=cjr.judge=1`. Compilation and runtime failures produce Runtime Error. This is a teaching judge for trusted programs.

`GET /jobs/{id}/events` sends Server-Sent Events with `output` snapshots and a final `done` event. The UI uses authenticated fetch with a streaming reader. Periodic snapshots are bounded to the first 64 KiB of live stdout, and are best effort. Flush output before a sleep to see it live. The result endpoint remains authoritative. Cancellation changes the row immediately, then the worker observes it and force-removes its own active container. These features target local execution. Batch submission and SQS have separate semantics.

## Observability

Run `./scripts/start.ps1 -Quick -Observe`. Open [Grafana](http://localhost:3000/d/cjr), [Prometheus](http://localhost:9090) and [Jaeger](http://localhost:16686). Select a job in the UI and copy its UUID. Remove the hyphens and paste it into Jaeger's trace search. The API exports a `POST /jobs` span and the worker exports an `execute job` child over OpenTelemetry OTLP/HTTP JSON. Trace export is asynchronous and best effort.

The API's internal `9091/metrics` listener publishes four aggregate gauges. Queue wait and execution p95 use a rolling 15-minute window. The queue measurement runs from creation to the most recent claim, including retry delays. Outbox lag is the oldest unpublished row's age. DLQ depth counts rows awaiting redrive. Keep the monitoring ports private because the local dashboards and traces cover every tenant.

To reproduce the checks, free the local ports and run `./scripts/test-observability.ps1` after building the runners. It uses Python 3 and a dedicated `cjr-lab` stack with a local receiver that returns 503 on first delivery. The script verifies the retry, trace, dashboard and metrics, writes `benchmarks/telemetry.json` and takes the lab down.

## Signed completion hooks

An operator can configure one HTTPS destination for one owner. Mount a separate secret file in the API container and set `WEBHOOK_URL`, `WEBHOOK_OWNER` and `WEBHOOK_SECRET_FILE` there. The secret must have at least 32 characters. Clients cannot supply a destination. Redirects are disabled. A database trigger records terminal transitions in the same transaction. The dispatcher leases pending events and tries up to six times with exponential delays. Old undelivered events for that owner can be delivered when the dispatcher is enabled.

Verify `X-CJR-Signature` as `sha256=` followed by the lowercase HMAC-SHA256 hex digest of the ASCII `X-CJR-Timestamp`, a dot and the exact raw JSON body. Use a constant-time comparison, reject stale timestamps and deduplicate by `event_id`. The payload contains only the event ID, job ID and status. The test overlay permits plain HTTP solely to the private `hook-test` service when its explicit test flag is enabled.

## Experimental Linux profile (untested)

Use a dedicated Linux test machine or VM, an unprivileged runner account, [rootless Docker](https://docs.docker.com/engine/security/rootless/), delegated cgroup v2 controls and a compatible [gVisor Docker runtime](https://gvisor.dev/docs/user_guide/quick_start/docker/). Register the runtime as `runsc` on that account's daemon. Review [gVisor rootless constraints](https://gvisor.dev/docs/user_guide/rootless/) before using the combination. Avoid weakening host protections to pass preflight.

Run `sh scripts/hardened.sh` from that account. It selects the user daemon socket, verifies rootless mode and systemd cgroups, checks for runsc, builds images and probes a constrained container before launching. The worker independently checks the configured runtime and uses `--runtime=runsc` on every cold and warm launch. A missing prerequisite stops startup. The worker still controls the selected daemon. Use a dedicated account and machine. This profile needs validation on a compatible Linux system. Keep Docker Desktop limited to trusted local demonstrations.
