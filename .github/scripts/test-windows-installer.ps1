#Requires -Version 7
#Requires -RunAsAdministrator
# Run on a clean Windows x64 runner. The two packages share the same unsigned payload.
param(
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][string]$PreviousSetup
)

$ErrorActionPreference = 'Stop'
$Binary = (Get-Item -LiteralPath $Binary).FullName
$version = (Get-Item -LiteralPath $Binary).VersionInfo.ProductVersion
$dir = "$env:ProgramFiles\rcY"
$exe = "$dir\remote-control.exe"
$link = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'rcY.lnk'
$arp = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\rcY_is1'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$silent = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/RESTARTEXITCODE=3010'

function Get-RcService {
    Get-CimInstance Win32_Service -Filter "Name='remote-control'"
}

# GUI-subsystem executables need explicit waits and redirected output in PowerShell.
function Invoke-Program([string]$Path, [string[]]$Arguments, [int]$ExpectedExit = 0) {
    $info = [Diagnostics.ProcessStartInfo]::new((Get-Item -LiteralPath $Path).FullName)
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $process = [Diagnostics.Process]::Start($info)
    $output = $process.StandardOutput.ReadToEndAsync()
    if (!$process.WaitForExit(120000)) {
        $process.Kill($true)
        throw "$Path timed out"
    }
    if ($process.ExitCode -ne $ExpectedExit) { throw "$Path exited with code $($process.ExitCode), expected $ExpectedExit" }
    if (!$output.Wait(5000)) { throw "$Path did not close stdout" }
    $output.Result.Trim()
}

function Install-PackageUnderTest($Package, $ExpectedVersion) {
    $null = Invoke-Program $Package $silent
    $entry = Get-ItemProperty -LiteralPath $arp
    if ($entry.DisplayName -ne 'rcY' -or $entry.DisplayVersion -ne $ExpectedVersion -or
        $entry.InstallLocation.TrimEnd('\') -ne $dir) {
        throw "Unexpected Apps entry $($entry.DisplayName) $($entry.DisplayVersion)"
    }
    if (!(Test-Path -LiteralPath $link)) { throw 'Missing Start menu shortcut' }
    $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
    if ($shortcut.TargetPath -ne $exe -or $shortcut.Arguments) { throw 'Incorrect Start menu shortcut' }
    if ((Invoke-Program $shortcut.TargetPath '--version') -ne "remote-control $version") { throw 'Wrong CLI version' }
    if ((Get-FileHash $exe).Hash -ne (Get-FileHash $Binary).Hash) { throw 'Installed bytes differ from portable EXE' }
}

function Remove-PackageUnderTest {
    $uninstaller = (Get-ItemPropertyValue -LiteralPath $arp -Name UninstallString).Trim('"')
    if ((Split-Path $uninstaller) -ne $dir) { throw 'Unexpected uninstaller path' }
    $null = Invoke-Program $uninstaller $silent
    # Inno's second phase waits for the original uninstaller to exit before deleting it.
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do {
        $left = $arp, $link, $exe, $uninstaller | Where-Object { Test-Path -LiteralPath $_ }
        if (!$left) { return }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Uninstall left $left behind"
}

function Get-ProfileDigest {
    (Get-FileHash -LiteralPath "$data\device.key", "$data\devices.txt", "$data\settings.txt", "$data\rcy.json").Hash -join ':'
}

if (!$version -or ![Environment]::Is64BitProcess) { throw 'Expected a versioned binary and 64-bit PowerShell' }
if (Get-RcService) { throw 'A remote-control service already exists' }
if (Get-ItemProperty $run -Name remote-control -ErrorAction SilentlyContinue) { throw 'Existing startup entry' }
foreach ($path in $dir, $arp, $link, "$env:ProgramFiles\remote-control", "$env:ProgramData\remote-control", 'HKLM:\SOFTWARE\remote-control') {
    if (Test-Path -LiteralPath $path) { throw "Use a clean runner, found $path" }
}

$originalAppData = $env:APPDATA
$env:APPDATA = Join-Path ([IO.Path]::GetTempPath()) "rcY test $([guid]::NewGuid())"
$data = "$env:APPDATA\remote-control"
try {
    Write-Host 'Check a fresh install without a service'
    Install-PackageUnderTest $PreviousSetup '0.0.0'
    if (Get-RcService) { throw 'Setup enabled the optional service' }

    # Give the older installed EXE distinct bytes so skipping the file copy cannot pass.
    Add-Content -LiteralPath $exe -AsByteStream -Value ([byte]0)
    $identity = Invoke-Program $exe 'id'
    $peer = Invoke-Program $exe @('id', '--key', "$env:APPDATA\peer.key")
    if (!$identity -or !$peer -or $identity -eq $peer) { throw 'Could not create test identities' }
    Set-Content "$data\devices.txt" "# remote-control devices v2`n$peer`tW`tTestPeer"
    Set-Content "$data\settings.txt" "public_relays=0`nlan_visible=0`nboot_online=0`nname=TestHost"
    Set-Content "$data\rcy.json" '{"kvm_enabled":false}'
    Set-Content "$dir\keep.txt" 'external file'
    $before = Get-ProfileDigest

    Write-Host 'Check recovery if an open file blocks replacement'
    $null = Invoke-Program $exe 'install-service'
    sc.exe config remote-control start= demand
    if ($LASTEXITCODE) { throw 'Could not set manual start' }
    $old = Get-RcService
    if ($old.State -ne 'Running' -or $old.StartMode -ne 'Manual') { throw 'Service fixture failed to start' }
    $lock = [IO.File]::OpenRead($exe)
    try {
        # Suppressed Abort/Retry/Ignore defaults to Abort (Inno exit 5).
        $null = Invoke-Program $Setup ($silent + '/NOCLOSEAPPLICATIONS') 5
    } finally {
        $lock.Dispose()
    }
    $old = Get-RcService
    if ($old.State -ne 'Running' -or (Get-ItemProperty $arp).DisplayVersion -ne '0.0.0') {
        throw 'Failed upgrade did not preserve the old installation'
    }

    Write-Host "Upgrade a running installation to $version"
    Install-PackageUnderTest $Setup $version
    $new = Get-RcService
    if ($new.State -ne 'Running' -or $new.ProcessId -eq $old.ProcessId -or
        $new.StartMode -ne 'Manual' -or $new.PathName -ne $old.PathName) { throw 'Service upgrade failed' }
    $status = Invoke-Program $exe 'service-status'
    if (!$status.Contains("device id $identity") -or !$status.Contains("$peer TestPeer") -or
        (Get-ProfileDigest) -ne $before) { throw 'Upgrade changed the device identity, pairing or settings' }

    Write-Host 'Check that a stopped service stays stopped and can still start'
    Stop-Service remote-control
    Install-PackageUnderTest $Setup $version
    if ((Get-RcService).State -ne 'Stopped') { throw 'Setup started a stopped service' }
    Write-Host 'Recover an in-app update after the EXE swap, then reject a redundant update'
    Set-ItemProperty -LiteralPath $arp -Name DisplayVersion -Value '0.0.0'
    Copy-Item -LiteralPath $exe -Destination "$exe.old"
    Add-Content -LiteralPath "$exe.old" -AsByteStream -Value ([byte]0)
    $retired = (Get-FileHash "$exe.old").Hash.ToLowerInvariant()
    $current = (Get-FileHash $exe).Hash.ToLowerInvariant()
    $journal = "$env:APPDATA\update-state.json"
    @{
        old_sha256 = $retired
        new_sha256 = $current
        old_version = '0.0.0'
        expected_version = $version
        service = $false
    } | ConvertTo-Json | Set-Content -LiteralPath $journal -Encoding utf8NoBOM
    $null = Invoke-Program $exe @('apply-update', '--target', $exe, '--staged', $Binary,
        '--expected-version', $version, '--expected-sha256', $current, '--state-dir', $env:APPDATA) 1
    $entry = Get-ItemProperty -LiteralPath $arp
    if ((Test-Path $journal) -or $entry.DisplayVersion -ne $version -or $entry.rcYPreviousSHA256 -ne $retired) {
        throw 'Updater did not refresh the installed Apps entry'
    }
    Start-Service remote-control
    if ((Get-RcService).State -ne 'Running') { throw 'Service could not restart' }

    Write-Host 'Remove the installed service and keep user files'
    $updateLock = "$dir\update.lock"
    [IO.File]::WriteAllBytes($updateLock, [byte[]]::new(0))
    if (!(Test-Path $run)) { New-Item -Path $run | Out-Null }
    New-ItemProperty -Path $run -Name remote-control -Value ('"' + $exe + '" lobby --hidden') | Out-Null
    Remove-PackageUnderTest
    if (Get-RcService) { throw 'Installed service left behind' }
    if (Test-Path -LiteralPath $updateLock) { throw 'Stale update lock' }
    if (Test-Path -LiteralPath "$exe.old") { throw 'Stale retired executable' }
    if (Get-ItemProperty $run -Name remote-control -ErrorAction SilentlyContinue) { throw 'Stale logon entry' }
    if ((Get-Content "$dir\keep.txt") -ne 'external file' -or (Get-ProfileDigest) -ne $before) {
        throw 'Uninstall changed user files'
    }

    Remove-Item -LiteralPath "$dir\keep.txt"

    Write-Host 'Install and uninstall alongside a portable service'
    $null = Invoke-Program $Binary 'install-service'
    $portable = Get-RcService
    if ($portable.State -ne 'Running') { throw 'Portable service failed to start' }
    Install-PackageUnderTest $Setup $version
    Set-Content -LiteralPath $updateLock 'external file'
    Set-Content -LiteralPath "$exe.old.1" 'external backup'
    New-ItemProperty -LiteralPath $arp -Name rcYPreviousSHA256 -Value $retired | Out-Null
    Remove-PackageUnderTest
    if ((Get-Content -LiteralPath $updateLock) -ne 'external file') { throw 'Removed unrelated file' }
    if ((Get-Content -LiteralPath "$exe.old.1") -ne 'external backup') { throw 'Removed unrelated backup' }
    Remove-Item -LiteralPath $updateLock, "$exe.old.1"
    $remaining = Get-RcService
    if ($remaining.State -ne 'Running' -or $remaining.ProcessId -ne $portable.ProcessId -or
        $remaining.PathName -ne $portable.PathName) { throw 'Setup or uninstall changed the portable service' }
} finally {
    $service = Get-RcService
    if ($service -and $service.PathName.Contains("$data\device.key")) {
        $null = Invoke-Program $Binary 'uninstall-service'
    }
    $testRoot = $env:APPDATA
    $env:APPDATA = $originalAppData
    if (!(Get-RcService) -and (Test-Path -LiteralPath $testRoot)) {
        Remove-Item -LiteralPath $testRoot -Recurse -Force
    }
}
