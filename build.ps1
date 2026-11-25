# Builds Mapulse (Rust UI) + mapulse-sensord (LHM helper, Native AOT) into .\dist
# Needs: Rust (msvc), .NET 8+ SDK, VS Build Tools with C++ (for the AOT link step).
param([switch]$NoHelper)
# native tools write progress to stderr; failures are caught via $LASTEXITCODE
$ErrorActionPreference = 'Continue'
Set-Location $PSScriptRoot

cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\mapulse.exe dist\ -Force -ErrorAction Stop

if (-not $NoHelper) {
    dotnet publish sensord\MapulseSensord.csproj -c Release -o sensord\bin\publish --nologo
    if ($LASTEXITCODE -ne 0) { throw "dotnet publish failed" }
    Copy-Item sensord\bin\publish\mapulse-sensord.exe dist\ -Force -ErrorAction Stop
}
Get-ChildItem dist | Format-Table Name, Length
