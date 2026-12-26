# Build from the project root so Cargo discovers .cargo/config.toml.
[CmdletBinding()]
param([switch]$Offline, [switch]$TestLaunch, [switch]$Versioned)
$ErrorActionPreference = 'Stop'

function Invoke-FoxCargo {
    param([Parameter(Mandatory)][string[]]$CargoArgs)
    & cargo.exe @CargoArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo $($CargoArgs[0]) failed (exit $LASTEXITCODE)." }
}

$project = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$target = 'x86_64-pc-windows-msvc'
Push-Location -LiteralPath $project
try {
    $common = @('--locked', '--target', $target, '--target-dir', 'target')
    if ($Offline) { $common += '--offline' }
    Invoke-FoxCargo -CargoArgs @('fmt', '--all', '--', '--check')
    Invoke-FoxCargo -CargoArgs (@('clippy', '--all-targets') + $common + @('--', '-D', 'warnings'))
    Invoke-FoxCargo -CargoArgs (@('test') + $common + @('--', '--test-threads=1'))
    Invoke-FoxCargo -CargoArgs (@('build', '--release') + $common)

    $exe = Get-Item -LiteralPath ".\target\$target\release\FoxUninstaller.exe"
    $check = Start-Process -FilePath $exe.FullName -ArgumentList '--check' -WindowStyle Hidden -PassThru
    if (!$check.WaitForExit(30000)) { throw 'The read-only self-test timed out.' }
    if ($check.ExitCode -ne 0) { throw "The self-test failed (exit $($check.ExitCode))." }

    if ($TestLaunch) {
        & (Join-Path $PSScriptRoot 'test-launch.ps1') -Path $exe.FullName -TestSelection -TestComparison -TestReceipts -TestLookup -TestLedger
    }

    $dist = Join-Path $project 'dist'
    if ($Versioned) {
        $version = $exe.VersionInfo.ProductVersion
        if ($version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') { throw 'Invalid EXE product version.' }
        $dist = Join-Path $dist "v$version"
    }
    if (!(Test-Path -LiteralPath $dist)) { New-Item -ItemType Directory -Path $dist | Out-Null }
    $out = Join-Path $dist 'FoxUninstaller.exe'
    Copy-Item -LiteralPath $exe.FullName -Destination $out
    $hash = (Get-FileHash -LiteralPath $out -Algorithm SHA256).Hash
    if ($hash -ne (Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash) { throw 'Copy verification failed.' }
    Write-Output "$out ($($exe.Length) bytes)"
    Write-Output "SHA256  $hash"
}
finally { Pop-Location }
