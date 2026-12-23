$dir = Join-Path (Split-Path -Parent $PSScriptRoot) '.local'
[IO.Directory]::CreateDirectory($dir) | Out-Null
$file = Join-Path $dir 'api-keys'
if (!(Test-Path -LiteralPath $file)) {
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        $lines = foreach ($owner in 'demo','guest') {
            $bytes = New-Object byte[] 32
            $rng.GetBytes($bytes)
            "$owner=" + [BitConverter]::ToString($bytes).Replace('-','').ToLowerInvariant()
        }
        [IO.File]::WriteAllLines($file,[string[]]$lines,[Text.UTF8Encoding]::new($false))
    } finally { $rng.Dispose() }
    Write-Host "Created two local API keys in $file. Keep this file private."
}
