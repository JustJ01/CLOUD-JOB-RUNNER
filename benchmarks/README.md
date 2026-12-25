# Local benchmark results

On 25 December 2026 the runner completed **5,400 verified Python jobs in 18 trials** on Docker Desktop. Each of the six configurations had three 300-job trials with zero retries and zero HTTP failures. The tables give the median of each metric across the three runs, including the median of the three per-run p95s. See the [raw measurements](runs/), [medians](medians.json) and [excluded runs](#failed-and-interrupted-runs).

## Worker scaling

Eight k6 clients submitted the next job as soon as they fetched the previous result. The warm pool was off. Each worker handled one job at a time.

| Workers | Jobs/s by run | Median jobs/s | Queue p95 (ms) | Execution p95 (ms) | End-to-end p95 (ms) |
|---:|:---|---:|---:|---:|---:|
| 1 | [1.485](runs/one-1.json) / [1.453](runs/one-2.json) / [1.332](runs/one-3.json) | **1.453** | 8,002.0 | 1,210.0 | 9,171.2 |
| 2 | [1.567](runs/two-1.json) / [2.242](runs/two-2.json) / [1.963](runs/two-3.json) | **1.963** | 4,761.5 | 1,660.5 | 6,380.2 |
| 4 | [2.327](runs/four-1.json) / [2.681](runs/four-2.json) / [2.437](runs/four-3.json) | **2.437** | 2,442.0 | 2,551.0 | 4,712.5 |

Median throughput rose **67.7%** from one to four workers and **24.1%** from two to four. With four workers, jobs spent less time waiting than with two workers (1,680 vs. 2,450 ms median) but occupied a worker longer (1,700 vs. 840 ms median). This limited the throughput gain.

## Was k6 sending enough work?

| Workers | Clients | Jobs/s | Worker occupancy | Mean jobs queued | VM CPU | k6 CPU (one core) |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 8 | 1.453 | 99.18% | 6.85 | 26.39% | 3.20% |
| 2 | 8 | 1.963 | 98.48% | 5.82 | 45.55% | 4.60% |
| 4 | 8 | 2.437 | 97.91% | 3.77 | 52.23% | 4.92% |
| 4 | 4 | 2.614 | 89.75% | 0.19 | 55.36% | 3.27% |

With four workers, four clients achieved [2.030](runs/four-vu4-1.json) / [2.614](runs/four-vu4-2.json) / [2.740](runs/four-vu4-3.json) jobs/s. Doubling the client count raised occupancy and queue length while median throughput fell from 2.614 to 2.437 jobs/s. With eight clients, workers held claims for 97.91% of available time and an average of 3.77 jobs were queued. This suggests k6 supplied enough work. A worker can be occupied while waiting on Docker, disk or CPU. These samples cannot isolate a single bottleneck.

Occupancy divides total time holding claims by worker count and the interval from first insert to last completion. Mean queue length divides the sum of queue waits by that interval. VM busy time comes from Linux `/proc/stat` across all four virtual processors, excluding idle time and I/O wait. The generator ran on Windows, where 100% k6 CPU means one logical processor. CPU figures average samples taken roughly once a second.

## Python under paced load

Four workers served four clients. Each client waited 800 ms after fetching a result. With the pool enabled, each worker can prepare one single-use Python container. A miss starts cold. The warm measurements include pool replenishment.

| Mode | Execution medians by run (ms) | Median execution (ms) | Execution p95 (ms) | End-to-end p95 (ms) |
|---|:---|---:|---:|---:|
| Cold | [1,100](runs/cold-1.json) / [1,315](runs/cold-2.json) / [610](runs/cold-3.json) | 1,100 | 1,580.0 | 1,744.5 |
| Warm | [550](runs/warm-1.json) / [710](runs/warm-2.json) / [420](runs/warm-3.json) | 550 | 1,190.5 | 1,399.6 |

Under paced Python load, enabling the pool **halved median execution time**, from 1,100 to 550 ms. The warm median was lower in each round. Execution p95 fell by 389.5 ms and end-to-end p95 fell by about 345 ms. In the first round, warm execution p95 was higher than cold. The comparison covers this setting, program and machine only. The workload uses ordinary one-program submissions, so it cannot quantify the benefit of compiling once for a multi-case judge.

## Crash recovery

In the [separate recovery trial](recovery.json), the script waited one second after observing RUNNING on a four-second Python job, then killed and restarted the only worker. The replacement claimed the same job **16.434 s** after the kill command and returned the verified result after **20.768 s**. The first attempt was marked `RECOVERED` and the second `COMPLETED` with one retry. This single observation includes Docker command time, reaper polling and API polling. The lab used a 15-second stale threshold. The demo defaults to 60 seconds. Retried jobs can repeat side effects.

## Stress job lifecycle

The [two-worker check](stress-lifecycle.json) used the default 60-second stale threshold and a 180-second attempt budget. A healthy 100-input job ran for **75.755 seconds** with one attempt and zero retries. Cancelling a second job after 50 of 100 inputs removed all three runner containers, including stopped ones.

A scratch file written by the fast solution survived into its next iteration. A child process scheduled to write a different marker left no marker in this test. A new job saw no file. Each stress role reuses its own container, so avoid depending on a clean filesystem between inputs. Standard judge cases receive fresh containers. See [verification](../README.md#verification) for the test commands.

## How to read the measurements

- The [environment](environment.json) was Docker Desktop on Windows, a Linux VM with four logical CPUs and 3.82 GiB RAM, PostgreSQL, Redis and k6 v2.4.0. The test used a separate Compose project with higher request and active-job limits. These results describe this laptop and workload.
- [k6](../scripts/load.js) submitted `print(sum(range(10000)))`, polled every 100 ms, and required COMPLETED and exactly `49995000` plus a newline. Throughput divides verified jobs by the k6 run duration. End-to-end time covers submission through retrieval on the host. The pacing sleep counts toward throughput and occurs after the latency measurement.
- A temporary trigger in the lab recorded Linux uptime at insert, claim and completion with 10 ms resolution. Execution includes container startup, running the code and finalization. Guest time and host time can advance at different rates, particularly on a busy VM. Percentiles from different distributions cannot be added.
- [Trial order](../scripts/study.py) varies between rounds. Each condition has a warm-up job outside the timed sample. In each JSON, `attempts` lists enqueue, claim and completion milliseconds relative to the first enqueue, an anonymous worker number and a retry count. `cpu_samples` lists elapsed seconds, VM busy percent and k6 percent of one core. A missing final k6 CPU sample means the process had already exited.
- The **Workers** replay uses the trial with median throughput for each worker count. It shows actual intervals from that one run. The summary cards use medians calculated separately for each metric. The [small pilot runs](pilots/) are preserved separately and excluded from these medians.

## Failed and interrupted runs

- In an [earlier one-worker attempt](one-incomplete.json), k6 verified 122 of 300 results before job deadlines and HTTP 429 responses caused the trial to fail. The VM showed high disk I/O pressure during the backlog. The measurements do not establish a single cause.
- A retry completed one trial before the session was interrupted during the next trial. After Docker restarted, the guest reported 4 KiB less RAM, so the configuration guard rejected the checkpoint. All 18 reported trials started from scratch with the same workload, 45-second deadline and success thresholds.
- [Cold](cold-incomplete.json) and [warm](warm-incomplete.json) incomplete trials and [pilots](pilots/) predate the timing changes. They are excluded. Complete trials alone cannot estimate availability.

## Reproduce locally

Use a dedicated idle lab. Run `./scripts/start.ps1` once to build the language images and provision keys, then `./scripts/stop.ps1` to release the ports. Use Python 3.10+ with `psutil` installed, k6 and Docker Desktop. Back up this directory first if you want to retain the recorded results. The script overwrites measurements and kills one lab worker during recovery testing.

```powershell
docker compose -p cjr-lab -f docker-compose.yml build api worker
python scripts/bench.py
python scripts/report.py
npm --prefix web run build
docker compose -p cjr-lab -f docker-compose.yml down
```

For an interrupted study, `python scripts/bench.py --resume` skips saved trials after comparing the workload, runner source hashes and VM configuration. Use this flag only with checkpoints from that study. The [report validator](../scripts/report.py) verifies the raw runs and writes the anonymized data bundled into the next console build. See [the demo guide](../DEMO.md#reproducing-the-evidence) for browser tests and the offline file. The [telemetry check](telemetry.json) ran separately on mixed jobs.
