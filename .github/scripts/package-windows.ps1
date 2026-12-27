#Requires -Version 7
# Build and exercise both artifacts on a fresh GitHub-hosted Windows runner.
param([Parameter(Mandatory)][string]$Binary)

$ErrorActionPreference = 'Stop'
$Binary = (Get-Item -LiteralPath $Binary).FullName
$outDir = Split-Path $Binary
$version = (Get-Item -LiteralPath $Binary).VersionInfo.ProductVersion
$compiler = Join-Path $env:RUNNER_TEMP 'InnoSetup'
$installer = "$compiler.exe"
Invoke-WebRequest 'https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-7.1.1-x64.exe' -OutFile $installer
if ((Get-FileHash $installer).Hash -ne '8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0') {
    throw 'Unexpected Inno Setup 7.1.1 x64 compiler download'
}
$process = Start-Process $installer -Wait -PassThru -ArgumentList "/PORTABLE=1 /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR=""$compiler"""
if ($process.ExitCode) { throw "Inno Setup installation failed ($($process.ExitCode))" }

$script = Join-Path $PSScriptRoot '..\..\apps\remote-control\windows\rcY.iss'
& "$compiler\ISCC.exe" /Qp "/DBinary=$Binary" "/O$outDir" $script
if ($LASTEXITCODE) { throw 'Failed to build rcY Setup' }

# The upgrade fixture stays outside the artifact directory.
& "$compiler\ISCC.exe" /Qp "/DBinary=$Binary" /DAppVersion=0.0.0 "/O$env:RUNNER_TEMP" $script
if ($LASTEXITCODE) { throw 'Failed to build upgrade fixture' }
& "$PSScriptRoot\test-windows-installer.ps1" -Binary $Binary -Setup "$outDir\rcY-v$version-windows-x64-setup.exe" -PreviousSetup "$env:RUNNER_TEMP\rcY-v0.0.0-windows-x64-setup.exe"
