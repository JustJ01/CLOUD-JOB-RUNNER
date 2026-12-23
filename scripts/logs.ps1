# Cloud Job Runner - View Logs
# This replaces "make logs" for Windows

Write-Host "📋 Viewing Cloud Job Runner logs (Press Ctrl+C to exit)..." -ForegroundColor Cyan
Write-Host ""

docker compose logs -f
