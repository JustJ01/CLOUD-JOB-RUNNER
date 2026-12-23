# One-time S3 setup for Cloud Job Runner artifact storage.
#
# Prerequisites: AWS CLI configured (`aws configure`) with permissions for
# S3 + the same region as AWS_REGION below. This is a MANUAL step - it
# touches real AWS resources and is never run by the test suites.
#
# Usage: .\scripts\aws-s3-setup.ps1 -Suffix <unique-suffix>
#
# The suffix is REQUIRED: S3 bucket names are globally unique, so the base
# name alone will almost certainly be taken. Use something unique to you,
# e.g. your initials plus AWS account ID tail: -Suffix "ak-123456789012".
# The script prints the exact S3_BUCKET value - use that same value in the
# application configuration (S3_BUCKET env var).

param(
    [Parameter(Mandatory = $true)]
    [string]$Suffix
)

if ($Suffix -notmatch '^[a-z0-9][a-z0-9-]{0,61}[a-z0-9]$') {
    throw "Suffix must be 2-63 chars: lowercase letters, numbers, hyphens (e.g. 'ak-123456789012')"
}

$Bucket = "cloud-job-runner-artifacts-$($Suffix.ToLower())"
$Region = "ap-south-1"

Write-Host "Creating S3 bucket: $Bucket ($Region)" -ForegroundColor Cyan

aws s3 mb "s3://$Bucket" --region $Region
if ($LASTEXITCODE -ne 0) {
    throw "bucket creation failed (it may already exist and be owned by you - continuing)"
}

Write-Host "Blocking public access..." -ForegroundColor Gray
aws s3api put-public-access-block `
    --bucket $Bucket `
    --public-access-block-configuration "BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true"

Write-Host "Setting 7-day expiry lifecycle..." -ForegroundColor Gray
$lifecycle = @'
{
  "Rules": [
    {
      "ID": "expire-job-artifacts",
      "Status": "Enabled",
      "Filter": { "Prefix": "jobs/" },
      "Expiration": { "Days": 7 }
    }
  ]
}
'@
$lifecycle | Out-File -Encoding utf8 "$env:TEMP\s3-lifecycle.json"
aws s3api put-bucket-lifecycle-configuration `
    --bucket $Bucket `
    --lifecycle-configuration "file://$env:TEMP\s3-lifecycle.json"

Write-Host ""
Write-Host "Done. Configure the application with this EXACT bucket name:" -ForegroundColor Green
Write-Host "  STORAGE_BACKEND=s3"
Write-Host "  S3_BUCKET=$Bucket"
Write-Host "  AWS_REGION=$Region"
Write-Host "And rebuild with: cargo build --features s3 (or docker compose build)"
