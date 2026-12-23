# Cloud Job Runner interview walkthrough

**Opening line** — I built a Rust service that accepts short programs, schedules them by priority, and runs each one in a fresh Docker container. I can show you which job ran first and what happened when a program exceeded its time budget.

## Choose a demo

- **Live on your laptop.** Start Docker Desktop and run `./scripts/start.ps1 -Quick` after the first build. Open [the console](http://localhost:8080) and sign in using the demo key from `.local/api-keys`. Keep the key off screen. Try the race on an idle stack with one worker. Avoid running the integration scripts during the demo because some stop services and change database rows.
- **Share with someone else.** Send only the single `showcase/index.html` file. They can download and open it in a browser, with no installation, server or network connection. It also works on a static host. It plays recorded local jobs and cannot execute arbitrary code. The seven individual examples and the four-job scheduling experiment are separate recordings. None of your unrelated job history or AWS settings are exported.
- **If Docker is unavailable.** Use the same offline file and say that it is a replay. The seven examples use recorded database timestamps. The worker comparison uses Linux uptime measured during the load tests. The playback deliberately slows short individual stages so a viewer can see them.

## Find a bug and play a match

1. Open **Arena → Break my code** and select **Run test**. With seed `42` the fast program takes absolute values, so it prints `6` for `-6`. The reference prints `-6`. Expand **Original failing input** to see what the generator produced. Replace `sum(abs(x) for x in values)` with `sum(values)` and run again.
2. Select **Code battles → Create room → Copy invite** as `demo`. Open the link in a separate private browser window on the same computer, then sign in as `guest`. Avoid showing the sign-in keys during screen sharing. Both windows display **Peak streak**.
3. Submit the Python starter as `demo`. It passes three cases before failing on an all-negative array. In the other window initialize `best = current = a[0]` and change the loop to `for x in a[1:]:`. Submit to see the other player reach 5/5. Both scoreboards show the winner. Each account can inspect its own submission.
4. Try **Big-O estimator** and describe what the chart measures. Then choose **Language race** and compare the four correct results. One worker processes them in sequence. More workers allow overlap, which can also change the timings.

The standalone file offers **Play recording** for each tool. It replays the saved inputs, scores and measurements without creating a live room. The browser speeds up the playback. The labels report the original measurements.

## A two-minute demonstration

| Time | Show | Explain |
|---|---|---|
| 0:00–0:25 | In Playground change `fibonacci(10)` to `fibonacci(15)` and run it. In replay mode, use the preset. | The API returns a job ID. It commits a job and an outbox row together before publishing to Redis. |
| 0:25–0:55 | Select **Examples → Priority race**. Watch the start order. | A two-second task holds the worker. Low, medium and high jobs arrive in that order. At the next claim the worker checks high first. Priority is non-preemptive. |
| 0:55–1:25 | Run **Runtime error** or **Timeout**. Click the ID in Output. | Compare queue wait, execution time, exit code and retry count. A broken program is a final result. A missing runner image is an infrastructure failure that can be retried. |
| 1:25–1:45 | Open **Job history**. Filter by language or status and open a row. | The browser polls the API. PostgreSQL stores job metadata and results. Export CSV for a filtered summary or JSON for one result. |
| 1:45–2:00 | Open **Workers**, select **k6 recordings** and switch from one to four lanes. Replay the crash. | Each bar represents a claim. After a worker died, the reaper returned the job to the queue and another process completed it. This can repeat side effects. |

## Live extensions

- **Debug a submission.** Select **Examples → Judge a wrong answer**. The program doubles the absolute value, so it prints `10` for `-5`. Open **Review test cases**. Case 1 passed, case 2 expected `-10` and case 3 was skipped. In live mode, reload, filter history by **Wrong Answer** and restore the submission. Replace `2 * abs(n)` with `2 * n` and run all three cases. The earlier submission keeps its original verdict.
- **Judge a submission.** In Python enter `print(2 * int(input()))`. Choose **Input & tests**, enable expected output, and enter `21` and `42`. Run once, then change the expectation to `43`. Explain why an exit code of zero can still mean Wrong Answer.
- **Show parallel execution.** In **Workers → Live** run a batch of four. Pause the view and click an attempt. To add workers locally, run `docker compose -p cloudjobrunner -f docker-compose.yml up -d --no-deps --scale worker=4 worker`. Restore `worker=1` before showing the priority race.
- **Stop a running job.** Clear the cases. Run `import time; print("started", flush=True); time.sleep(5)` and cancel it after the first line appears. The worker sees the cancellation and removes its own runner.
- **Show ownership.** Sign out and use the guest key. This account has a separate history. Never reveal either key on screen.
- **Explain a measurement.** Open the [benchmark report](benchmarks/README.md). Going from two to four workers improved median throughput by 8.4% at eight clients. Median queue wait fell from 2.01 s to 1.12 s, while median execution rose from 0.69 s to 1.18 s. Occupancy exceeded 98% even though VM CPU averaged below 60%. The measurements include Docker startup and waiting on shared resources.
- **Follow a trace.** Start with `-Observe`, open the job details and use the job ID without hyphens in Jaeger. Explain the API span, queue wait and worker span.

## Questions worth preparing

**What if Redis goes down after a database commit?** The outbox relay retries publication. A duplicate message can reach a worker, but a conditional PostgreSQL update only claims a queued job once. A worker crash and stale-job recovery can cause a later attempt. Avoid claiming exactly-once execution.

**What does the time limit measure?** The worker gives a job its requested time plus two seconds of startup and cleanup slack. The UI measures runtime from the database claim to completion. That includes Docker startup and compilation. Memory is the configured limit, not measured consumption.

**What about starvation?** Redis normally checks high priority first. An eligible queue head waiting at least 30 seconds by default can override priority. The oldest eligible head wins. The priority race uses fresh submissions on one idle worker.

**Can this safely run arbitrary public code?** Keep it local. The Docker worker controls the host daemon. Limits and a network-disabled runner reduce risk, but public use would require stronger isolation, secret handling, auditing and a hardened execution boundary. Never publish the live API or the Docker socket.

**What was actually deployed?** The live showcase runs locally with Redis, PostgreSQL and Docker. S3 and SQS were tested separately before teardown. Batch and ECS are optional deployment paths. This demo requires no cloud services.

## Reproducing the evidence

Use an idle local stack. Run these commands in `web/` with Node 24 and npm.

```powershell
npm ci
npm test
npm run build
```

- `npm run record` intentionally submits eleven local jobs and replaces the two recording files. Run `npm test` and `npm run build` afterwards. Copy `web/dist/showcase/index.html` to the top-level `showcase/index.html` to refresh the shareable file.
- `npm run test:replay` checks the standalone file with networking disabled. `npm run test:live` also tests the running console with real submissions. Set `CHROMIUM_PATH` to your Chromium executable or install the matching headless browser with `npx playwright-core install chromium --only-shell`. Screenshots go to `web/test-results/`.
- `npm run record:arena` runs the bundled examples on the local API as `demo` and `guest` and refreshes `src/arena-recording.json`. Rebuild the console and standalone file after recording. Only the sample results and match progress are saved.
- `npm run test:arena:offline` checks the four replays at desktop and mobile widths. `npm run test:arena` runs the live examples, including two browser sessions and cancellation. Use an idle disposable stack with the default two accounts.
- After editing the console, run `docker compose build console` and `docker compose up -d --no-deps console` in the repository root before running browser tests.

## Résumé wording

- Built a multi-user code execution platform and online judge in Rust for Python, Java, C++ and Rust with priority scheduling, idempotent submissions, live output and automatic crash recovery.
- Increased median local throughput by 48%, from 1.49 to 2.21 Python jobs/s, by scaling from one to four workers in k6 tests with eight clients and three 300-job runs per configuration.
- Reduced median Python execution time by 29% under paced load using single-use prewarmed containers, from 900 to 635 ms across three complete trials per setting.

For the interview, mention that execution p95 increased slightly and two additional paced runs had timeouts. See the [full results](benchmarks/README.md#failed-and-interrupted-runs). An alternative reliability bullet is “Verified automatic recovery after killing a worker mid-job, with a replacement claiming the same job in 16.4 seconds and returning its result in 20.8 seconds in a local fault-injection test.”
