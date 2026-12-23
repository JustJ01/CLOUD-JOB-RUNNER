# One-time SQS setup for Cloud Job Runner queue migration.
#
# Prerequisites: AWS CLI configured (`aws configure`) with permissions for
# SQS + the same region as below. This is a MANUAL step - it touches real
# AWS resources and is never run by the test suites.
#
# Usage: .\scripts\aws-sqs-setup.ps1

$Region = "ap-south-1"
$Prefix = "cloud-job-runner"

Write-Host "Creating FIFO queues in $Region..." -ForegroundColor Cyan

$queues = @(
    "$Prefix-high.fifo",
    "$Prefix-medium.fifo",
    "$Prefix-low.fifo",
    "$Prefix-dlq.fifo"
)

$urls = @{}
foreach ($q in $queues) {
    Write-Host "  $q" -ForegroundColor Gray
    $url = aws sqs create-queue `
        --queue-name $q `
        --attributes FifoQueue=true,ContentBasedDeduplication=true,VisibilityTimeout=30 `
        --region $Region `
        --query QueueUrl --output text
    if ($LASTEXITCODE -ne 0) {
        throw "failed to create queue $q"
    }
    $urls[$q] = $url
}

Write-Host ""
Write-Host "Done. Configure the services with:" -ForegroundColor Green
Write-Host "  QUEUE_BACKEND=sqs"
Write-Host "  SQS_HIGH_URL=$($urls["$Prefix-high.fifo"])"
Write-Host "  SQS_MEDIUM_URL=$($urls["$Prefix-medium.fifo"])"
Write-Host "  SQS_LOW_URL=$($urls["$Prefix-low.fifo"])"
Write-Host "  SQS_DLQ_URL=$($urls["$Prefix-dlq.fifo"])"
Write-Host "And rebuild with: cargo build --features sqs (or docker compose build)"
Write-Host ""
Write-Host "Note: delivery is at-least-once. Duplicates collapse via the" -ForegroundColor Gray
Write-Host "worker's atomic DB claim - no code changes needed for idempotency." -ForegroundColor Gray
