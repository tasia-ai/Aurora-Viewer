param(
    [string]$Php = 'php'
)

$ErrorActionPreference = 'Stop'
$command = Get-Command $Php -ErrorAction SilentlyContinue
if ($null -eq $command) {
    Write-Host "PHP CLI not found ('$Php'). Install PHP 8.0+ or pass -Php with its path; the backend tests were not run."
    exit 2
}

$failed = 0
foreach ($name in @('weather_store_test.php', 'weather_auth_test.php', 'weather_current_test.php', 'account_test.php')) {
    & $command.Source (Join-Path $PSScriptRoot $name)
    if ($LASTEXITCODE -ne 0) { $failed = $LASTEXITCODE }
}
exit $failed
