# Builds the app and the installer into dist\.
#   .\build.ps1          release build
#   .\build.ps1 -Test    runs the tests first
param([switch]$Test)
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    if ($Test) {
        cargo test --workspace
        if ($LASTEXITCODE) { throw 'Tests failed' }
    }
    cargo build --release -p noctis
    if ($LASTEXITCODE) { throw 'Building the app failed' }
    $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
    $app = Join-Path $target 'release\noctis.exe'
    # The installer carries the finished program inside.
    $env:NOCTIS_PAYLOAD = $app
    cargo build --release -p noctis-setup
    if ($LASTEXITCODE) { throw 'Building the installer failed' }
    New-Item -ItemType Directory -Force dist | Out-Null
    Copy-Item $app dist\noctis.exe -Force
    Copy-Item (Join-Path $target 'release\noctis-setup.exe') dist\noctis-setup.exe -Force
    Get-ChildItem dist | Select-Object Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } }
}
finally {
    Remove-Item Env:NOCTIS_PAYLOAD -ErrorAction SilentlyContinue
    Pop-Location
}
