$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)

function Invoke-CheckedCargo([string[]]$Arguments) {
    & cargo @Arguments
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed: $($Arguments -join ' ')" }
}

Write-Host "[1/4] Workspace check..."
Invoke-CheckedCargo @('check', '--workspace', '--all-targets', '--locked')

Write-Host "[2/4] Workspace tests..."
Invoke-CheckedCargo @('test', '--workspace', '--locked')

Write-Host "[3/4] Strict Clippy..."
Invoke-CheckedCargo @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')

Write-Host "[4/4] OAuth broker Python unit tests..."
& python -m unittest discover -s oauth-broker -v
if ($LASTEXITCODE -ne 0) { throw "OAuth broker unit tests failed" }

Write-Host "All verification gates passed."
