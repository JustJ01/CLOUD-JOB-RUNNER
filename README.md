# Cloud Job Runner

Run Python, Rust, C++ and Java programs in disposable Docker containers.
Follow each job from a priority queue to a worker and inspect the result.
The local stack uses Rust, Axum, PostgreSQL and Redis. It runs on a laptop
without an AWS account or cloud credits.

**[Code Arena](#code-arena) · [Interview walkthrough](DEMO.md) · [Local setup](#start-the-local-stack) · [API](#api) · [Operations](OPERATIONS.md) · [Measurements](benchmarks/README.md)**

Each API key has an independent job history and quotas. Use the editor to
supply standard input or test cases, watch live stdout, and cancel a running
local job. Inspect queue latency and retries in the optional monitoring stack.

Explore the [worker timeline](showcase/workers.png) or the [judge](showcase/judge.png).
In [local k6 tests](benchmarks/README.md), median throughput rose from **1.49 to
2.21 Python jobs/s** as workers increased from one to four. Each worker count
had three 300-job trials with eight clients. The report also covers client
load, crash recovery and the single-use Python pool under paced load.

![Cloud Job Runner showing the editor, queue and worker, output and recent jobs](showcase/preview.png)

## Code Arena

**Find the bug in your solution, then challenge a friend.** Open **Arena** in the
[offline demo](showcase/index.html) for recorded runs, or use the
[live Arena](http://localhost:8080/#arena) after starting the local stack.

| Tool | Try it |
|---|---|
| [Break my code](showcase/arena.png) | Compare a fast solution with a reference on generated inputs. Seed 42 exposes a sign bug. The reducer gets the example down to `-6`. |
| [Code battles](showcase/battle.png) | Race a second local account on the same five tests. Watch both scores change while each player’s source stays private. |
| [Big-O estimator](showcase/complexity.png) | Plot median program time at five input sizes and compare linear, linearithmic and quadratic fits. Startup and noise can make the result inconclusive. |
| [Language race](showcase/race.png) | Edit four solutions, check their answers and compare program time and peak resident memory side by side. |

To play a live match, sign in as `demo`, choose **Code battles → Create room**
and copy the invite. Open it in a private window on the same computer and sign
in as `guest`. Keep the live stack on localhost. See the
[walkthrough](DEMO.md#find-a-bug-and-play-a-match) and [limits](OPERATIONS.md#code-arena).

## Try the scheduler

1. **For an offline tour**, download [showcase/index.html](showcase/index.html)
   and open the file in a browser. It includes seven recorded local examples,
   a scheduling experiment and four Arena replays. All assets are bundled.
   Replay mode accepts only preset examples.
2. **For live execution**, [start the local stack](#start-the-local-stack),
   open [the playground](http://localhost:8080), sign in and change `fibonacci(10)`
   to `fibonacci(15)` and press **Ctrl+Enter**. Inspect the result by clicking
   its job ID.
3. In either mode choose **Examples → Priority race**. A running job keeps
   one worker busy while three more arrive in low, medium, high order.
   Compare their arrival order with the order in which the worker starts them.
   Open **System** to see how the database claim and queue fit together.

4. Open **Workers**. Switch between 1, 2 and 4 workers in **k6 recordings**,
   drag the slider and select a bar to see one job’s timings. Use **Replay at 4×**
   to follow a recorded worker failure. In **Live**, submit a batch and open any
   recent attempt for its result.

5. Choose **Examples → Judge a wrong answer**, then **Review test cases**.
   The [case comparison](showcase/comparison.png) shows the first differing
   character and the skipped test. In live mode, remove `abs()` to fix the
   program. Find the submission later by verdict in **Job history** and
   select **Open in playground** to restore the original code and tests.

Use trusted code on a private machine. For sharing, send only the standalone
HTML file. The live worker controls the selected Docker daemon. Keep it private.

## Architecture

```text
client -> Axum API -> PostgreSQL job + outbox
                         |
                         v
                  Redis or SQS queue
                         |
                         v
                 worker atomic claim
                    |             |
              local Docker     AWS Batch
                runners         executor
                    |             |
                    +------> PostgreSQL / S3 result
```

- `web`: responsive CodeMirror playground, live status, searchable job history,
  scheduling demo, dead-letter controls and a standalone recorded tour.
- `api`: validation, job/status/result endpoints, cancellation, DLQ redrive,
  statistics, health checks, and an outbox relay.
- `worker`: recoverable dequeue, atomic job claiming, local execution or
  Batch submission, retry/DLQ policy, orphan recovery, retention, and a
  second outbox relay.
- `executor`: leased/idempotent AWS Batch execution path.
- `libs/db`: idempotent schema migrations and operational indexes.
- `libs/queue`: Redis and SQS queue implementations.
- `libs/storage`: PostgreSQL-inline and S3 artifact implementations.
- `libs/execution`: shared runner contract and failure classification.
- `runners`: isolated language images and their structured-result scripts.

## Reliability and security

- Job creation, redrive, retries, and orphan recovery use a transactional
  outbox, so a queue outage does not strand a `QUEUED` row.
- Redis dequeues move jobs to recoverable processing lists before the
  database claim. SQS uses visibility timeouts. Duplicate deliveries collapse
  through the conditional PostgreSQL claim.
- Batch executors acquire a per-attempt database token and lease. Concurrent
  or stale executors cannot finalize the same job.
- Infrastructure failures retry and eventually enter the DLQ; compilation,
  runtime, timeout, and resource-limit failures are final user outcomes.
- Local runners have no network, a read-only root filesystem, no Linux
  capabilities, `no-new-privileges`, PID/CPU/memory limits, and bounded tmpfs.
- Captured stdout and stderr are capped at 64 KiB each.

See the [runner contract and retry rules](OPERATIONS.md#runner-results-and-retries).

## Prerequisites

- The offline demo needs only a recent browser.
- Live execution needs Docker Desktop using Linux containers, or Docker
  Engine with Compose. The first build downloads dependencies and images.
- Use PowerShell for startup or `make up` and `make down` on Linux.
- Development checks use Rust 1.94.1 or newer and Node.js 24 with npm.

## Start the local stack

```powershell
./scripts/start.ps1
```

The first run builds four language images, the API, worker and console.
The startup script generates random keys for `demo` and `guest`. Enter the
value after `demo=` in `.local/api-keys` at the sign-in screen. Keep this file
private. Jobs created before authentication remain unassigned in PostgreSQL.
For later sessions with current images, run `./scripts/start.ps1 -Quick`.
Add `-Observe` for Prometheus, Grafana and Jaeger. See the [operations guide](OPERATIONS.md)
for setup, limits, signing, runtime isolation and trace lookup.
Open [the live console](http://localhost:8080) or
[recorded mode](http://localhost:8080/?replay).
The console and the [API](http://localhost:8000/health) bind to loopback only.
PostgreSQL and Redis stay on the Compose network.

To stop services and keep the job history, run

```powershell
./scripts/stop.ps1
```

## API

Use `X-API-Key` for all job, battle, timeline, stats and DLQ routes. [OpenAPI JSON](http://localhost:8000/openapi.json)
and the health check are public on localhost. List endpoints accept `limit`
(1–100) and `offset` (zero or more). Filter `/jobs` with `q` (part of a job ID),
`language`, `status` (including `DLQ`) and `verdict`. Filters apply before paging. Send `Idempotency-Key` with submissions
on `POST /jobs` for safe client retries. See [input examples and verdicts](OPERATIONS.md#mini-judge-and-live-stdout).

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/jobs` | Submit a job |
| `GET` | `/jobs` | Page through this owner's jobs |
| `GET` | `/jobs/:id` | Read job metadata |
| `GET` | `/jobs/:id/submission` | Reopen your original source, inputs, tests and limits |
| `GET` | `/jobs/:id/result` | Read status and output (`202` while pending) |
| `POST` | `/jobs/:id/cancel` | Cancel a queued or locally running job |
| `GET` | `/jobs/:id/events` | Receive live stdout snapshots over SSE |
| `POST` | `/battles` | Create a room |
| `POST` | `/battles/:id/join` | Join the second seat or reconnect |
| `GET` | `/battles/:id` | Read the problem, both scores and winner as a member |
| `POST` | `/battles/:id/submit` | Send `language` and `code` for the server-selected cases |
| `GET` | `/timeline` | Latest 180 local attempts for this owner, including retries |
| `GET` | `/stats` | Owner's job and DLQ statistics |
| `GET` | `/health` | Check PostgreSQL and queue connectivity |
| `GET` | `/dlq` | Page through this owner's DLQ |
| `POST` | `/dlq/:id/redrive` | Atomically reset and requeue a DLQ job |

Example:

```powershell
$key = ((Get-Content .local/api-keys -TotalCount 1) -split '=',2)[1]
$headers = @{ 'X-API-Key' = $key }
$body = @{
    language = "python"
    code = 'print("hello")'
    timeout = 5
    memory_limit = 256
    priority = "HIGH"
} | ConvertTo-Json

$job = Invoke-RestMethod http://localhost:8000/jobs `
    -Headers $headers -Method POST -ContentType application/json -Body $body

Invoke-RestMethod -Headers $headers "http://localhost:8000/jobs/$($job.job_id)/result"
```

Accepted limits default to 1-10 seconds, 64-512 MB, and at most 100,000
source bytes. Priorities are `HIGH`, `MEDIUM`, and `LOW`. Local Docker enforces
the requested memory limit. Batch uses the job definition's memory setting.

## Verification

For a disposable local run, stop the main project first. Start Docker Desktop
and use the following from the repository root. The integration suite
seeds a test DLQ row, ages a test job and adjusts a test rate counter.

```powershell
./scripts/init-keys.ps1
$env:COMPOSE_PROJECT_NAME = 'cjr-lab'
$env:COMPOSE_FILE = 'docker-compose.yml'
docker compose up -d --build
python scripts/integration.py
docker compose down
Remove-Item Env:COMPOSE_PROJECT_NAME, Env:COMPOSE_FILE
```

Build the language images with `./scripts/start.ps1` once before this run.
The [benchmark guide](benchmarks/README.md) documents the separate crash and load tests.

For the interface, run the following from the repository root. The build
produces a live console in `web/dist/index.html` and a static replay in
`web/dist/showcase/index.html`. See the [walkthrough](DEMO.md#reproducing-the-evidence)
for browser tests and instructions to refresh the recordings.

```powershell
npm --prefix web ci --ignore-scripts
npm --prefix web test
npm --prefix web run build
```

For the Rust workspace, run

```powershell
cargo fmt --all -- --check
cargo test --workspace --all-features --all-targets -j 1
cargo clippy --workspace --all-features --all-targets -j 1 -- -D warnings
```

Run the integration suites on a disposable local Docker stack. Before
`scripts/test-executor.ps1`, build its separate image with
`docker build -f executor/Dockerfile -t cloud-job-runner-executor:local .`

| Script | Coverage |
|---|---|
| `scripts/test.ps1` | API validation and all four languages |
| `scripts/test-security.ps1` | isolation, limits, and attack cases |
| `scripts/test-scheduling.ps1` | priority, cancellation, and load |
| `scripts/test-idempotency.ps1` | duplicate delivery collapse |
| `scripts/test-outbox.ps1` | queue-outage recovery |
| `scripts/test-failure-semantics.ps1` | user vs infrastructure failures |
| `scripts/test-dlq.ps1` | dead-letter and redrive behavior |
| `scripts/test-dlq-retention.ps1` | DLQ statistics and expiry |
| `scripts/test-executor.ps1` | Batch executor contract locally |
| `scripts/test-s3-storage.ps1` | S3 artifact behavior |

## Configuration

See `.env.example` for runtime settings. The local Compose file supplies
working PostgreSQL and Redis defaults. Notable selectors are:

- `QUEUE_BACKEND=redis|sqs`
- `STORAGE_BACKEND=local|s3`
- `EXECUTION_MODE=local|batch-submit`
- `SERVER_ADDR=0.0.0.0:8000`
- `MAX_RETRIES`, `REAPER_STALE_SECONDS`
- `DLQ_RETENTION_DAYS`, `DLQ_PURGE_INTERVAL_SECONDS`
- `OUTBOX_RELAY_INTERVAL_SECONDS`, `OUTBOX_RELAY_AGE_SECONDS`
- `BATCH_MAX_ATTEMPTS` (must equal the Batch retry strategy; default 3)

AWS adapters are compile-time features:

```powershell
cargo build -p cloud-job-runner-api --features "s3 sqs"
cargo build -p cloud-job-runner-worker --features "s3 sqs batch"
cargo build -p cloud-job-runner-executor --features s3
```

The [AWS guide](AWS_MIGRATION_GUIDE.md) covers temporary credentials, the
Compose override, the four FIFO queues, and the Batch command mapping.

## Scope boundaries

The live service is for trusted users on a private machine. Isolation of job histories
and API budgets does not protect a shared Docker daemon from a compromised worker.
Keep the worker socket private. Opening a submission reads its saved source and test inputs using your
API key. For external storage this requires the original artifact to remain
available. Treat the key as access to all of your submissions.

AWS adapters are optional. The [deployment plan](AWS_MIGRATION_GUIDE.md)
documents the private ECS and Batch path and its remaining work. AWS tests
can incur charges. Run trusted samples only on Batch until the executor's
credentials, role and network are isolated from submitted programs.
