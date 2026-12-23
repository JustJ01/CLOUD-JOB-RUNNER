# Local benchmark results

**Median throughput increased 48% from one to four workers at eight clients.** Each configuration has three complete 300-job runs. The [raw trials](runs/) include timing and CPU samples. The [summary](medians.json) reports the median across the three runs for each metric, including the median of the three per-run p95s. Two additional timed runs failed the correctness threshold and appear [below](#failed-and-interrupted-runs).

## Worker scaling

Eight k6 virtual users kept submitting Python work as soon as the previous result arrived. The single-use pool was off. Each worker could execute one job at a time.

| Workers | Jobs/s by run | Median jobs/s | Queue p95 | Execution p95 | End-to-end p95 |
|---:|:---|---:|---:|---:|---:|
| 1 | [1.699](runs/one-1.json) / [1.489](runs/one-2.json) / [1.336](runs/one-3.json) | **1.489** | 8,391.0 ms | 1,190.5 ms | 9,747.3 ms |
| 2 | [1.806](runs/two-1.json) / [2.350](runs/two-2.json) / [2.035](runs/two-3.json) | **2.035** | 4,782.5 ms | 1,581.5 ms | 6,494.6 ms |
| 4 | [2.827](runs/four-1.json) / [2.161](runs/four-2.json) / [2.206](runs/four-3.json) | **2.206** | 2,540.5 ms | 2,530.5 ms | 5,503.4 ms |

Going from two to four workers added 8.4% throughput. Median wait fell from 2,010 to 1,120 ms while median execution increased from 690 to 1,180 ms. The slower executions offset some of the queueing benefit. In the second round, two workers actually finished more jobs per second than four.

## Was k6 sending enough work?

| Workers | Clients | Jobs/s | Worker occupancy | Mean jobs queued | VM CPU | k6 CPU (one core) |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 8 | 1.489 | 99.19% | 6.70 | 33.13% | 3.99% |
| 2 | 8 | 2.035 | 98.83% | 5.75 | 48.35% | 4.98% |
| 4 | 8 | 2.206 | 98.34% | 3.77 | 58.45% | 4.26% |
| 4 | 4 | 3.189 | 88.69% | 0.21 | 68.94% | 2.63% |

Eight clients kept all four workers occupied over 98% of the time with nearly four jobs queued on average. k6 used less than 5% of a core in the median run. This argues against an underfed queue. Four clients on the same four workers produced [3.255](runs/four-vu4-1.json) / [3.189](runs/four-vu4-2.json) / [1.924](runs/four-vu4-3.json) jobs/s, beating eight clients in two of three rounds. Higher concurrency increased queueing and did not reliably increase throughput.

The four-worker, eight-client VM CPU readings ranged from 47.74% to 85.50%. These measurements cannot separate Docker launch overhead, CPU contention, storage and VM scheduling. They give no evidence of sustained full-VM CPU saturation. Use the same client count for any worker-scaling claim.

Occupancy is total time holding claims divided by the worker count and the interval from first insert to last completion. Mean queue length is the sum of waits divided by that same interval. VM CPU measures busy time across all four virtual processors from Linux `/proc/stat`, excluding idle and I/O wait. k6 CPU is the generator process’s utilization on the Windows host, where 100% means one logical CPU. Both CPU figures average samples taken approximately once a second. An occupied worker can be waiting for Docker or an I/O operation.

## Python under paced load

Four clients each waited 800 ms after fetching a result. Four workers ran with the same Python image, program and 256 MB limit. With the pool enabled, each worker can prepare one single-use Python container. Misses still start cold. This comparison measures the setting as a whole, including replenishment.

| Mode | Execution medians by run (ms) | Median execution | Execution p95 | End-to-end p95 |
|---|:---|---:|---:|---:|
| Cold | [520](runs/cold-1.json) / [2,150](runs/cold-2.json) / [900](runs/cold-3.json) | 900 ms | 1,912.5 ms | 2,312.2 ms |
| Warm | [490](runs/warm-1.json) / [635](runs/warm-2.json) / [710](runs/warm-3.json) | 635 ms | 2,021.0 ms | 2,324.0 ms |

The median of the run medians fell **29.4% under paced Python load**, from 900 to 635 ms. Execution p95 rose by 108.5 ms. The direction of the median change was consistent across rounds, but its size varied substantially. The timeout runs and the restarts below limit this comparison. A fixed gain for other workloads would be misleading.

## Crash recovery

A separate [kill and restart test](recovery.json) used a single worker and a four-second Python job. The script waited for RUNNING, waited one more second, then issued SIGKILL to the lab worker and restarted it. The replacement claimed the same job ID **16.384 s** after the kill command. The verified result arrived after **20.830 s**. The timeline showed the first attempt as `RECOVERED` and the second as `COMPLETED`. Times include Docker commands, reaper polling and API observation. The stale threshold was 15 seconds in the lab and defaults to 60 seconds in the demo. This is one observation. A retry can repeat external side effects.

## How to read the measurements

- The [environment](environment.json) was Docker Desktop on Windows, a Linux VM with four logical CPUs and 3.82 GiB RAM, PostgreSQL, Redis and k6 v2.4.0. The test used a separate Compose project with higher request and active-job limits. These results describe this laptop and workload.
- [k6](../scripts/load.js) submitted `print(sum(range(10000)))`, polled every 100 ms, and required COMPLETED and exactly `49995000` plus a newline. Throughput divides verified jobs by the k6 run duration. End-to-end time covers submission through retrieval on the host. The pacing sleep counts toward throughput and occurs after the latency measurement.
- A temporary trigger in the lab recorded Linux uptime at insert, claim and completion with 10 ms resolution. Execution includes container startup, running the code and finalization. Guest time and host time can advance at different rates, particularly on a busy VM. Percentiles from different distributions cannot be added.
- [Trial order](../scripts/study.py) varies between rounds. Each condition has a warm-up job outside the timed sample. In each JSON, `attempts` lists enqueue, claim and completion milliseconds relative to the first enqueue, an anonymous worker number and a retry count. `cpu_samples` lists elapsed seconds, VM busy percent and k6 percent of one core. A missing final k6 CPU sample means the process had already exited.
- The **Workers** replay uses the trial with median throughput for each worker count. It shows actual intervals from that one run. The summary cards use medians calculated separately for each metric. The [small pilot runs](pilots/) are preserved separately and excluded from these medians.

## Failed and interrupted runs

- Two early pilots used guest wall time. One yielded 296 verified outputs after a negative runner duration broke output parsing. Another returned 300 outputs but included inverted database timestamps. The runners and benchmark now use Linux uptime for durations.
- Docker stopped while preparing the first warm trial. A later Windows restart interrupted the second four-worker run. The script resumed from complete files after verifying the workload hash and VM configuration. Host background load and memory pressure varied across sessions.
- The [first warm attempt](warm-incomplete.json) verified 294/300 results with six timeouts. A [cold attempt](cold-incomplete.json) verified 221/300 with 79 timeouts. Both had zero HTTP failures. They failed the k6 success threshold and were repeated without changing the timeout. The tables describe complete trials. They do not estimate availability or the probability of a timeout.

## Reproduce locally

Use a dedicated idle lab. Run `./scripts/start.ps1` once to build the language images and provision keys, then `./scripts/stop.ps1` to release the ports. Use Python 3.10+ with `psutil` installed, k6 and Docker Desktop. Back up this directory first if you want to retain the recorded results. The script overwrites measurements and kills one lab worker during recovery testing.

```powershell
docker compose -p cjr-lab -f docker-compose.yml build api worker
python scripts/bench.py
python scripts/report.py
npm --prefix web run build
docker compose -p cjr-lab -f docker-compose.yml down
```

For an interrupted study, `python scripts/bench.py --resume` skips saved trials. Use this flag only with checkpoints from that study. The [report validator](../scripts/report.py) verifies the raw runs and writes the anonymized data bundled into the next console build. See [the demo guide](../DEMO.md#reproducing-the-evidence) for browser tests and the offline file. The [telemetry check](telemetry.json) ran separately on mixed jobs.
