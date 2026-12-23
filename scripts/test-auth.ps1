$testKey = $env:CJR_API_KEY
if (!$testKey) {
    $file = Join-Path (Split-Path -Parent $PSScriptRoot) '.local/api-keys'
    $testKey = (Get-Content -LiteralPath $file -TotalCount 1).Split('=',2)[1]
}
$testOwner = if ($env:CJR_TEST_OWNER) { $env:CJR_TEST_OWNER } else { 'demo' }
if ($testOwner -cnotmatch '^[A-Za-z0-9_-]{1,64}$') { throw 'Invalid test owner' }
$PSDefaultParameterValues = $PSDefaultParameterValues.Clone()
$PSDefaultParameterValues['Invoke-RestMethod:Headers'] = @{ 'X-API-Key' = $testKey }
$PSDefaultParameterValues['Invoke-WebRequest:Headers'] = @{ 'X-API-Key' = $testKey }
