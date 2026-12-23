# Cloud Job Runner deployment plan

**First milestone — run trusted samples locally with S3 and SQS.** Stop after step 3 if you only want to prove the adapters. This avoids provisioning RDS, network gateways or endpoints, and always-on ECS services until the basic integration works.

**Full deployment — private, single-tenant pilot.** The API now requires a private tenant key file. Mount it through a managed secret at /run/secrets/cjr_keys before starting an API task. Configure Redis for the admission budgets and set EXECUTION_MODE=batch-submit on the API for a Batch pilot. The Batch executor starts submitted programs in the same container as its database credentials and AWS job role. Keep access restricted to trusted operators and trusted samples. A private subnet alone cannot make arbitrary code safe.

## What is left

| Area | Current implementation | Next action |
|---|---|---|
| Local service | API, PostgreSQL migrations, Redis, four runners, priority, cancellation, outbox, retry and DLQ | Run the [Docker suites](README.md#verification) on a disposable stack. Run the Rust and browser checks locally. |
| AWS adapters | S3, SQS, Batch submission, leased executor and database configuration are in the Rust workspace | Prove the S3 round trip and all three priority queues in steps 1–3. |
| AWS deployment | Two setup scripts and container builds are available. No deployment workflow or infrastructure stack ships here. | Manually create the network, database, roles, images, Batch definitions and **both** ECS services in steps 4–7. |
| Before unattended operation | The worker logs the AWS job ID and stores a submission timestamp. Its boot sweep only rescues old, unsubmitted claims. | Persist the AWS ID per claim and reconcile failed, timed-out and never-started jobs using Batch events or polling. Test loss of DB connectivity and worker restarts. |
| Before untrusted submissions | [The executor](executor/src/main.rs) invokes [the runner](libs/execution/src/lib.rs) directly with inherited environment and network access. The Batch path does not enforce the request's memory limit. | Separate execution from the credentialed coordinator. Deny runner access to credentials, metadata and the database. Enforce resource limits, kill descendants on timeout and test isolation. Add API access control before any public exposure. |

Autoscaling, infrastructure as code and deployment automation can follow the pilot. A UI, billing and multi-tenant accounts are outside the current [scope](README.md#scope-boundaries).

## 1. Check the local stack and sign in

Use PowerShell 7 in the project root with Docker Desktop running Linux containers, Compose 2.24.4+ and AWS CLI v2 on PATH. The locked AWS packages require Rust 1.94.1 or newer for host builds. Use a disposable local database for integration tests. Some suites stop services or modify job rows.

```powershell
docker info --format '{{.ServerVersion}}'
docker compose version
aws --version
./scripts/check.ps1
./scripts/start.ps1
Invoke-RestMethod http://localhost:8000/health
./scripts/test.ps1
docker build -f executor/Dockerfile -t cloud-job-runner-executor:local .
./scripts/test-executor.ps1
```

Check each test summary. Run the remaining local suites listed in the README **before** changing backends. Wait until all jobs finish, then run `docker compose down` without `-v`. The local API and console bind to `127.0.0.1`. Keep them private.

In **Billing and Cost Management → Budgets**, [set a cost alert](https://docs.aws.amazon.com/cost-management/latest/userguide/budgets-managing-costs.html). Alerts do not cap spending. Both setup scripts target **Mumbai (`ap-south-1`)**. Use one sandbox account and this region throughout. Use [IAM Identity Center](https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-sso.html) or an existing short-lived role profile. The example assumes a provisioning profile named `cjr-setup`.

```powershell
aws configure sso --profile cjr-setup  # once, if using Identity Center
aws sso login --profile cjr-setup
$env:AWS_PROFILE = 'cjr-setup'
$env:AWS_REGION = 'ap-south-1'
aws sts get-caller-identity
```

Check the account and role before continuing. Never use root credentials. Stop on any CLI error. The steps below can create billable resources.

## 2. Create one bucket and four queues

Use a fresh sandbox. For existing resources, inspect them and reuse their actual names and URLs instead of rerunning setup. The scripts use fixed queue names. Keep the smoke test separate from any live consumers.

```powershell
$suffix = [guid]::NewGuid().ToString('N').Substring(0,12)
./scripts/aws-s3-setup.ps1 -Suffix $suffix
$env:S3_BUCKET = "cloud-job-runner-artifacts-$suffix"
aws s3api get-public-access-block --bucket $env:S3_BUCKET
aws s3api get-bucket-lifecycle-configuration --bucket $env:S3_BUCKET
./scripts/aws-sqs-setup.ps1
foreach ($lane in 'high','medium','low','dlq') {
    $url = aws sqs get-queue-url --queue-name "cloud-job-runner-$lane.fifo" --query QueueUrl --output text
    if ($LASTEXITCODE -ne 0 -or !$url) { throw "Missing queue $lane" }
    Set-Item -Path "Env:SQS_$($lane.ToUpperInvariant())_URL" -Value $url
}
```

- **S3 → bucket → Permissions and Management**. Confirm all four public access blocks are enabled and review the `jobs/` lifecycle. The helper prints success even if a later configuration call fails. Its **7-day expiry** is shorter than the **30-day** database DLQ default. Before relying on redrive, extend or disable expiration to cover queue time, redrive and result retention. There is no automatic expiry for every completed database row.
- **SQS → Queues**. Check `cloud-job-runner-{high,medium,low,dlq}.fifo`, FIFO, content-based deduplication and 30-second visibility. Save all four URLs and the exact bucket name. The application uses PostgreSQL `dlq_at` for `/dlq`. The fourth queue is not automatically wired as a native SQS redrive policy.

## 3. Test S3 and SQS while keeping Docker execution

Use a **separate temporary test profile** named `cjr-smoke` in the same account with just the S3 and SQS permissions in step 5 for local API and worker operations. The [startup helper](scripts/start-aws-smoke.ps1) uses the profile's account ID and the four standard queue names from step 2. It checks the HIGH queue, passes [temporary credentials](https://docs.aws.amazon.com/cli/latest/reference/configure/export-credentials.html) to Compose and waits for API health. It never creates AWS infrastructure. Anyone with Docker access can inspect container credentials. Never use the provisioning role in containers or share rendered Compose output.

```powershell
aws configure sso --profile cjr-smoke  # once, if using Identity Center
aws sso login --profile cjr-smoke
$bucket = Read-Host 'Exact existing S3 bucket name from step 2'
./scripts/start-aws-smoke.ps1 -Bucket $bucket -Build
$env:COMPOSE_PROJECT_NAME = 'cjr-smoke'
./scripts/test-s3-storage.ps1
```

The override builds both services with `s3 sqs`, binds the API to localhost and leaves PostgreSQL and the Docker runners local. Redis may start as a Compose dependency. It is unused with `QUEUE_BACKEND=sqs`. Wait for health, then require **Backend under test: S3** and **Failed: 0**. This script also passes in local mode, so the backend label matters. Check `jobs/<uuid>/code` and the output keys in S3.

**Restart or renew a session.** Run `aws sso login --profile cjr-smoke` when needed, then `./scripts/start-aws-smoke.ps1 -Bucket $bucket` with the existing bucket name. Use `-Build` after Dockerfile or source changes. Restarting a container alone reuses its original credentials. In a new shell, set `$env:COMPOSE_PROJECT_NAME = 'cjr-smoke'` before running the storage test so it queries the right database.

**If health fails**, check `docker compose -p cjr-smoke ps`, then query `/stats` and `/health` on `http://127.0.0.1:8000`. A working `/stats` confirms the API can query PostgreSQL. If only `/health` fails, check the HIGH queue URL, session expiry, `sqs:GetQueueAttributes` and whether the container has the system CA bundle for HTTPS. The health endpoint does not exercise S3.

Use the probe below for all three priorities. For stronger evidence, stop only the smoke worker with `docker compose -p cjr-smoke stop worker`, submit the three jobs, check the three SQS queues for visible messages, then run `docker compose -p cjr-smoke start worker` before polling.

```powershell
$base = 'http://127.0.0.1:8000'
$jobs = foreach ($priority in 'HIGH','MEDIUM','LOW') {
    $body = @{language='python'; code="print('$priority')"; priority=$priority; timeout=5; memory_limit=256} | ConvertTo-Json
    $job = Invoke-RestMethod "$base/jobs" -Method Post -ContentType 'application/json' -Body $body
    [pscustomobject]@{ Id=$job.job_id; Expected=$priority }
}
```

```powershell
foreach ($job in $jobs) {
    $deadline = (Get-Date).AddMinutes(5)
    do {
        Start-Sleep -Seconds 2
        $result = Invoke-RestMethod "$base/jobs/$($job.Id)/result"
    } while ($result.status -in 'QUEUED','RUNNING' -and (Get-Date) -lt $deadline)
    if ($result.status -ne 'COMPLETED' -or ([string]$result.stdout).Trim() -ne $job.Expected) {
        throw "Check job $($job.Id) and service logs"
    }
    Write-Host "$($job.Expected) passed"
}
```

Wait for the queues to drain. When finished, run `docker compose -p cjr-smoke down` from the project root and close this shell. Keep the smoke database separate from the default local database. Do not point two independent databases at the same live queues.

## 4. Prepare a private AWS environment

Proceed only after step 3 passes. Use a clean database and empty, dedicated queues. No local history is migrated by these steps.

1. **VPC** — choose private subnets in two Availability Zones with DNS enabled. Give ECS and Batch a path to ECR API and registry, S3, CloudWatch Logs, Secrets Manager, SQS and the Batch API via scoped [VPC endpoints](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/vpc-endpoints.html) where available or controlled NAT egress. Check endpoint security groups, private DNS and S3 routes. Both NAT and interface endpoints can incur ongoing charges.
2. **Security groups** — give API, worker and Batch tasks separate groups. Allow API TCP 8000 only from a trusted private client or internal load balancer. No worker or Batch inbound rule is needed. Allow database TCP 5432 only from the three task groups and a controlled administration path. Keep public IPs disabled.
3. **RDS → Create database** — choose private PostgreSQL, database `jobrunner`, the DB subnet group and the database security group. Configure backups. Create a non-master application role with ownership of the application schema for API and worker startup migrations. Give the executor a separate login with schema usage and only required `SELECT` and `UPDATE` on `jobs` after migration.
4. **Secrets Manager** — store separate application and executor connection strings as plaintext secret values, never in source control. Inject each through the container `secrets` field as `DATABASE_URL`. Percent-encode credentials. Enforce TLS on RDS and use `sslmode=require` at minimum for a private pilot. For server verification, package the [RDS CA bundle](https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/UsingWithRDS.SSL.html) in the images and use `sslmode=verify-full&sslrootcert=/path/to/bundle.pem`. Alternatively the code reads `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_NAME`, `DATABASE_USER` and secret `DATABASE_PASSWORD` when `DATABASE_URL` is absent. The URL takes precedence.
5. **CloudWatch Logs** — create log groups for API, worker and executor with a short pilot retention period. Use `awslogs` with the correct region, group and stream prefix.

## 5. Create IAM roles and publish three images

Use roles trusted by `ecs-tasks.amazonaws.com`. Scope resources to this account, region, queue ARNs, job definitions, log groups, secrets and `arn:aws:s3:::<bucket>/jobs/*`. Do not attach administrator policies to workloads.

| Role | Permissions needed |
|---|---|
| [Execution roles](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/task_execution_IAM_role.html) for ECS and Batch | ECR pulls and log writes via `AmazonECSTaskExecutionRolePolicy`, plus `secretsmanager:GetSecretValue` for that workload's DB secret and `kms:Decrypt` if using a customer-managed key. |
| API task | `sqs:SendMessage` on priority queues, `sqs:GetQueueAttributes` on HIGH, `sqs:ReceiveMessage` and `sqs:DeleteMessage` on DLQ for redrive. S3 `PutObject` and `DeleteObject` for source, `GetObject` for outputs. |
| Worker task | `sqs:ReceiveMessage` and `sqs:DeleteMessage` on priority queues, `sqs:SendMessage` for republishing and DLQ, `batch:SubmitJob` for the queue and four definitions. A submit-only worker does not run language images. |
| Batch job | `s3:GetObject` for source, `s3:PutObject` for outputs and `s3:DeleteObject` for partial upload cleanup. No SQS or Batch submission access. |
| Local smoke profile | Combine the API and worker SQS permissions with API and executor object permissions. No Batch, provisioning, IAM or DB-secret access. |

In **ECR → Private repositories**, create `cloud-job-runner-api`, `cloud-job-runner-worker` and `cloud-job-runner-executor`. Use a fresh tag per release. The executor contains all four toolchains. Only the local Docker worker needs four separate language images.

From a new PowerShell window with [ECR push permissions](https://docs.aws.amazon.com/AmazonECR/latest/userguide/docker-push-ecr-image.html), verify the account and run the following. Stop if any build fails.

```powershell
$env:AWS_PROFILE = 'cjr-setup'
$env:AWS_REGION = 'ap-south-1'
aws sso login --profile cjr-setup
$account = aws sts get-caller-identity --query Account --output text
if ($LASTEXITCODE -ne 0 -or $account -notmatch '^\d{12}$') { throw 'Check account' }
$registry = "$account.dkr.ecr.ap-south-1.amazonaws.com"
$tag = Get-Date -Format 'yyyyMMdd-HHmmss'
aws ecr get-login-password --region ap-south-1 | docker login --username AWS --password-stdin $registry
if ($LASTEXITCODE) { throw 'ECR login failed' }
$features = @{api='s3 sqs'; worker='s3 sqs batch'; executor='s3'}
foreach ($name in 'api','worker','executor') {
    $image = "$registry/cloud-job-runner-${name}:$tag"
    docker build --platform linux/amd64 -f "$name/Dockerfile" --build-arg "FEATURES=$($features[$name])" -t $image .
    if ($LASTEXITCODE) { throw "Build failed for $name" }
    docker push $image
    if ($LASTEXITCODE) { throw "Push failed for $name" }
    Write-Host $image
}
```

## 6. Configure AWS Batch

In **Batch → Compute environments**, create a managed Fargate environment on the private subnets with the Batch task security group. Start with a small maximum such as 2 vCPUs. Wait for `VALID`. Create the enabled job queue `cloud-job-runner-queue` and attach the environment.

Register four **single-container [Fargate job definitions](https://docs.aws.amazon.com/batch/latest/userguide/fargate-job-definitions.html)** named `cloud-job-runner-python`, `cloud-job-runner-cpp`, `cloud-job-runner-rust` and `cloud-job-runner-java`. All use the same executor image tag, Linux x86_64, execution role, job role, executor DB secret, logging and common environment from step 7. Start with 1 vCPU and 2048 MiB per job for testing. These container-wide limits do not implement per-request memory limits.

**Set the command array on every definition.** The [worker](worker/src/main.rs) sends two Batch parameters. The [executor](executor/src/main.rs) reads environment variables. [Batch substitutes parameters in command elements](https://docs.aws.amazon.com/batch/latest/userguide/job_definition_parameters.html), so use this exact array as `containerProperties.command`. Each placeholder must occupy its own element.

```json
["/bin/sh", "-c", "export JOB_ID=\"$1\" BATCH_NONCE=\"$2\" && exec /usr/local/bin/executor", "_", "Ref::JOB_ID", "Ref::BATCH_NONCE"]
```

Set `BATCH_MAX_ATTEMPTS=3` on the executor and apply these job definition fields. The executor exits 0 after recording a user result, including compilation errors. Exit 2 refuses invalid or stale work. Exit 1 indicates an infrastructure failure. AWS supplies `AWS_BATCH_JOB_ATTEMPT`. A [Batch timeout](https://docs.aws.amazon.com/batch/latest/userguide/job_timeouts.html) is an outer guard and does not trigger the normal [retry strategy](https://docs.aws.amazon.com/batch/latest/userguide/job_retries.html).

```json
{
  "timeout": { "attemptDurationSeconds": 120 },
  "retryStrategy": {
    "attempts": 3,
    "evaluateOnExit": [
      { "onExitCode": "2", "action": "EXIT" },
      { "onExitCode": "1", "action": "RETRY" },
      { "onReason": "*", "action": "EXIT" }
    ]
  }
}
```

## 7. Run two ECS services and verify the pilot

Create an **ECS cluster** and two Linux x86_64 Fargate task definitions using `awsvpc`. Give each its own image, [task role](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/task-iam-roles.html), execution role, DB secret and logs. Start one API task first, check migrations, grant the executor its DB permissions, then start one worker. Use ECS services with desired count 1. The worker needs no Docker socket on AWS.

| Container | Environment |
|---|---|
| API, worker, executor | `AWS_REGION=ap-south-1`, `STORAGE_BACKEND=s3`, `S3_BUCKET=<exact name>`, `S3_THRESHOLD_BYTES=32768`, secret `DATABASE_URL` |
| API and worker | `QUEUE_BACKEND=sqs`, `SQS_HIGH_URL`, `SQS_MEDIUM_URL`, `SQS_LOW_URL`, `SQS_DLQ_URL` from step 2 |
| API only | `SERVER_ADDR=0.0.0.0:8000`, container port 8000 |
| Worker only | `EXECUTION_MODE=batch-submit`, `BATCH_JOB_QUEUE=cloud-job-runner-queue`, `BATCH_JOB_DEFINITION_PREFIX=cloud-job-runner` |
| Executor only | `BATCH_MAX_ATTEMPTS=3`, command from step 6. Use [Batch secrets](https://docs.aws.amazon.com/batch/latest/userguide/specifying-sensitive-data-secrets.html) for the executor DB URL. |

Verify from a trusted client inside the VPC or through a private connection. Use the API task's private address on port 8000 or an internal load balancer with an IP target group and `/health` check.

- [ ] `GET /health` returns `{"status":"ok"}`. This checks PostgreSQL and the HIGH queue only.
- [ ] Repeat the step 3 probe with the private base URL. Match each application UUID in worker logs to the AWS Batch job ID. Check the executor log, terminal API status and output for each language using trusted examples. The local PowerShell integration suites assume localhost and Docker.
- [ ] Run `print('x' * 40000)` in Python. Verify full output through `/jobs/<id>/result` and objects under `jobs/<id>/`. A syntax error must return `FAILED` without repeated user execution. Confirm a deliberate short timeout returns `TIMEOUT`.
- [ ] Check `/stats` and `/dlq`. Alarm on old queue messages, Batch failures, prolonged `RUNNING` rows and ECS task exits. Trigger a controlled failure on the disposable stack and verify recovery. A missing terminal DB write can leave a submitted job stuck. Investigate its Batch ID before redriving anything.

**Rollback and costs.** Stop submissions and let in-flight jobs finish. For a bad release, restore previous ECS task revisions and register the previous executor image and command as the newest active revision for each language. The worker selects definitions by name. For teardown, scale both services to zero, remove pilot services and any load balancer, disable and delete the Batch queue before the compute environment, and deregister pilot definitions. Decide what DB snapshot and artifacts to retain before removing a test DB, bucket or queues. Review NAT gateways, endpoints, public IPs, snapshots, ECR images, secrets and retained logs for continuing charges. Remove only resources dedicated to this pilot.
