param(
    [string]$Php = 'php'
)

$ErrorActionPreference = 'Stop'
$command = Get-Command $Php -ErrorAction SilentlyContinue
if ($null -eq $command) {
    Write-Host "PHP CLI not found ('$Php'). Install PHP 8.0+ or pass -Php with its path; the weather tests were not run."
    exit 2
}

& $command.Source (Join-Path $PSScriptRoot 'weather_store_test.php')
exit $LASTEXITCODE
