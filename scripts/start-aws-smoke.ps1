# Start or refresh the local S3/SQS stack using existing resources only.
param(
    [Parameter(Mandatory = $true)]
    [ValidateNotNullOrEmpty()]
    [string]$Bucket,
    [switch]$Build
)

$ErrorActionPreference = 'Stop'
& "$PSScriptRoot/init-keys.ps1"
$region = 'ap-south-1'
$profileName = 'cjr-smoke'
$account = aws sts get-caller-identity --profile $profileName --region $region --query Account --output text --no-cli-pager
if ($LASTEXITCODE -ne 0 -or $account -notmatch '^\d{12}$') {
    throw 'Check the account with aws sso login --profile cjr-smoke and retry.'
}

# Use the fixed names created by aws-sqs-setup.ps1. The smoke role does
# not need permission to list queues or look up their URLs.
$settings = @{
    AWS_REGION = $region
    S3_BUCKET = $Bucket
}
foreach ($lane in 'high', 'medium', 'low', 'dlq') {
    $settings["SQS_$($lane.ToUpperInvariant())_URL"] = "https://sqs.$region.amazonaws.com/$account/cloud-job-runner-$lane.fifo"
}

# Probe exactly the SQS operation used by /health before replacing containers.
aws sqs get-queue-attributes --profile $profileName --region $region --queue-url $settings.SQS_HIGH_URL --attribute-names ApproximateNumberOfMessages --no-cli-pager | Out-Null
if ($LASTEXITCODE) { throw 'Cannot read the HIGH queue. Check the account, region and sqs:GetQueueAttributes.' }

$session = aws configure export-credentials --profile $profileName --format process --no-cli-pager | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or !$session.AccessKeyId -or !$session.SecretAccessKey -or !$session.SessionToken) {
    throw 'Temporary credentials required. Run aws sso login --profile cjr-smoke.'
}
$settings.AWS_ACCESS_KEY_ID = $session.AccessKeyId
$settings.AWS_SECRET_ACCESS_KEY = $session.SecretAccessKey
$settings.AWS_SESSION_TOKEN = $session.SessionToken

$saved = @{}
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    foreach ($key in $settings.Keys) {
        $saved[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
        [Environment]::SetEnvironmentVariable($key, $settings[$key], 'Process')
    }
    $compose = @('-p', 'cjr-smoke', '-f', 'docker-compose.yml', '-f', 'docker-compose.aws.example.yml')
    docker compose @compose config --quiet
    if ($LASTEXITCODE) { throw 'Invalid smoke configuration.' }
    $buildFlag = if ($Build) { '--build' } else { '--no-build' }
    docker compose @compose up -d $buildFlag
    if ($LASTEXITCODE) { throw 'Compose startup failed. Use -Build if images are missing.' }
}
finally {
    foreach ($key in $saved.Keys) {
        [Environment]::SetEnvironmentVariable($key, $saved[$key], 'Process')
    }
    Pop-Location
}

$deadline = (Get-Date).AddSeconds(60)
do {
    try {
        $health = Invoke-RestMethod http://127.0.0.1:8000/health -TimeoutSec 8
        if ($health.status -eq 'ok') {
            Write-Host "cjr-smoke healthy. AWS session expires at $($session.Expiration)."
            return
        }
    }
    catch {
        # Compose can return while migrations or service startup are in progress.
    }
    Start-Sleep -Seconds 2
} while ((Get-Date) -lt $deadline)
throw 'Health check failed. Check /stats for database access and docker compose -p cjr-smoke logs --tail 20 api worker for errors.'
