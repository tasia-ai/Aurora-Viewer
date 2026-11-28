<#
.SYNOPSIS
    Builds "Tasia Viewer.app" from the built viewer: the executable in
    Contents/MacOS, the files of package.ps1 (licences, notices, install
    metadata) with the icon and the translated texts of Info.plist in
    Contents/Resources. The macOS job of the release runs it (PowerShell 7);
    signing and notarization come after, in the workflow.
.EXAMPLE
    ./scripts/package-macos.ps1 -Exe target/release/aurora-viewer -Out "Tasia Viewer.app"
#>
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Out,
    # repository whose files go in the bundle (default: this script's)
    [string]$Source = (Split-Path $PSScriptRoot -Parent)
)
$ErrorActionPreference = 'Stop'

if (Test-Path -LiteralPath $Out) { Remove-Item -LiteralPath $Out -Recurse -Force }
$contents = Join-Path $Out 'Contents'
$macos = Join-Path $contents 'MacOS'
$resources = Join-Path $contents 'Resources'
New-Item -ItemType Directory -Force -Path $macos, $resources | Out-Null

# the files every package carries, then the executable where macOS runs it
# (code only in Contents/MacOS: the signature seals the rest as resources)
& (Join-Path $PSScriptRoot 'package.ps1') -Exe $Exe -Out $resources -Source $Source
Move-Item -LiteralPath (Join-Path $resources (Split-Path $Exe -Leaf)) -Destination (Join-Path $macos 'aurora-viewer')

# MAJOR.MINOR.PATCH of the build, the only form CFBundleShortVersionString
# takes (a beta's pre-release part and the commits since the tag are left out)
$version = (Get-Content -LiteralPath (Join-Path $resources 'aurora-install.json') -Raw | ConvertFrom-Json).version
if ($version -notmatch '^(\d+\.\d+\.\d+)') { throw "Invalid package version: $version" }
$plist = Get-Content -LiteralPath (Join-Path $Source 'packaging/macos/Info.plist') -Raw
Set-Content -LiteralPath (Join-Path $contents 'Info.plist') -Value $plist.Replace('@VERSION@', $Matches[1]) -Encoding utf8NoBOM -NoNewline
Set-Content -LiteralPath (Join-Path $contents 'PkgInfo') -Value 'APPL????' -Encoding ascii -NoNewline

# Build the platform icon from our existing Tasia artwork on the macOS runner.
$logo = Join-Path $Source 'assets/branding/tasia-logo.png'
$iconset = Join-Path ([IO.Path]::GetTempPath()) ("tasia-icon-" + [Guid]::NewGuid().ToString('N') + '.iconset')
New-Item -ItemType Directory -Path $iconset -ErrorAction Stop | Out-Null
try {
    foreach ($size in @(16, 32, 128, 256, 512)) {
        foreach ($scale in @(1, 2)) {
            $pixels = $size * $scale
            $suffix = if ($scale -eq 2) { '@2x' } else { '' }
            $file = Join-Path $iconset "icon_${size}x${size}${suffix}.png"
            & sips -z $pixels $pixels $logo --out $file | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "Failed to create Tasia icon: $file" }
        }
    }
    & iconutil -c icns $iconset -o (Join-Path $resources 'Tasia.icns')
    if ($LASTEXITCODE -ne 0) { throw 'Failed to compile Tasia.icns' }
} finally {
    Remove-Item -LiteralPath $iconset -Recurse -Force
}
Get-ChildItem -LiteralPath (Join-Path $Source 'packaging/macos') -Directory -Filter '*.lproj' | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination $resources -Recurse
}
"${Out}: Tasia Viewer $version"
