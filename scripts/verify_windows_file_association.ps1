<#
.SYNOPSIS
  Verify the .floatproj file association registered by the Float DAW NSIS installer (Issue #139).

.DESCRIPTION
  Run after installing. Checks that
    1. .floatproj maps to a ProgID, and the ProgID's shell\open\command runs the installed
       float-desktop.exe with the document as "%1";
    2. starting the runtime with the document path as its only argument (what Explorer does
       with that command) opens that project, headless through floatctl;
    3. with -Shell, opening the .floatproj file through the shell (ShellExecute, the same
       path as a double-click) starts the installed float-desktop.exe with that document path.
  Per-user installs write to HKCU, machine-wide installs to HKLM; HKCU wins when both exist,
  as it does for Explorer. The Tauri NSIS template registers the command as
  `<install dir>\float-desktop.exe "%1"` (the executable path is not quoted); a quoted
  executable path is accepted too.

.PARAMETER InstallDir
  Directory holding float-desktop.exe and floatctl.exe.
.PARAMETER Shell
  Also open the document through the shell and check the started process.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$InstallDir,
    [switch]$Shell
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Get-DefaultValue {
    param([string]$Path)
    foreach ($hive in 'HKCU', 'HKLM') {
        $key = Get-Item -LiteralPath "${hive}:\$Path" -ErrorAction SilentlyContinue
        if ($key) { return [pscustomobject]@{ Hive = $hive; Value = [string]$key.GetValue('') } }
    }
    return $null
}

$installDir = (Resolve-Path -LiteralPath $InstallDir).Path.TrimEnd('\')
$desktop = Join-Path $installDir 'float-desktop.exe'
$ctl = Join-Path $installDir 'floatctl.exe'
foreach ($exe in $desktop, $ctl) {
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "missing $exe" }
}

# 1. Registry: extension -> ProgID -> open command.
$extension = Get-DefaultValue 'Software\Classes\.floatproj'
if (-not $extension -or [string]::IsNullOrWhiteSpace($extension.Value)) {
    throw '.floatproj has no ProgID registered under Software\Classes'
}
$progId = $extension.Value
Write-Host "ok: .floatproj -> '$progId' ($($extension.Hive))"
$command = Get-DefaultValue "Software\Classes\$progId\shell\open\command"
if (-not $command -or [string]::IsNullOrWhiteSpace($command.Value)) {
    throw "ProgID '$progId' has no shell\open\command"
}
if ($command.Value -notmatch '^"?(?<exe>.+?\.exe)"?\s+"%1"$') {
    throw "open command [$($command.Value)] is not '<exe> `"%1`"'"
}
if ($Matches['exe'] -ne $desktop) {
    throw "open command runs [$($Matches['exe'])], expected the installed [$desktop]"
}
Write-Host "ok: open command is $($command.Value) ($($command.Hive))"

# 2. Opening a document by path.
$work = Join-Path ([IO.Path]::GetTempPath()) ("float-assoc-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path "$work\config", "$work\working", "$work\docs" | Out-Null
# Restore the caller's values (including "unset") in finally; they are process-wide.
$savedConfigDir = [Environment]::GetEnvironmentVariable('FLOAT_CONFIG_DIR', 'Process')
$savedWorkDir = [Environment]::GetEnvironmentVariable('FLOAT_WORK_DIR', 'Process')
$env:FLOAT_CONFIG_DIR = "$work\config"
# Documents open from a working copy; keep it inside the scratch directory.
$env:FLOAT_WORK_DIR = "$work\working"
# PIDs of processes this script started; only these are stopped on exit.
$startedPids = [System.Collections.Generic.HashSet[int]]::new()
# Documents are often double-clicked from paths with spaces.
$project = Join-Path "$work\docs" 'Example Song.floatproj'
$marker = 'Opened from document argument'

function Invoke-Ctl {
    param([string[]]$CtlArgs)
    $output = & $ctl @CtlArgs
    if ($LASTEXITCODE -ne 0) { throw "floatctl $($CtlArgs -join ' ') failed ($LASTEXITCODE)" }
    return $output
}

# PID of the runtime this script launched, from its discovery file in the scratch work dir.
function Get-RuntimePid {
    $discovery = Get-ChildItem -LiteralPath "$work\working" -Recurse -Force -Filter 'automation.json' -ErrorAction SilentlyContinue |
        Where-Object { $_.Directory.Name -eq '.floatdaw' } | Select-Object -First 1
    if (-not $discovery) { return $null }
    return [int](Get-Content -LiteralPath $discovery.FullName -Raw | ConvertFrom-Json).pid
}

function Stop-Runtime {
    $runtimePid = Get-RuntimePid
    if (-not $runtimePid) { throw "automation.json not found under $work\working" }
    [void]$startedPids.Add($runtimePid)
    Invoke-Ctl @('--project', $project, 'shutdown') | Out-Null
    $process = Get-Process -Id $runtimePid -ErrorAction SilentlyContinue
    if ($process -and -not $process.WaitForExit(60000)) {
        throw "runtime (pid $runtimePid) did not exit within 60s after shutdown"
    }
    # Exited cleanly: nothing left to stop (avoids touching a reused PID later).
    [void]$startedPids.Remove($runtimePid)
}

function Wait-ForProject {
    param([string]$Label)
    $deadline = (Get-Date).AddSeconds(90)
    while ((Get-Date) -lt $deadline) {
        $raw = & $ctl --project $project state 2>$null
        if ($LASTEXITCODE -eq 0 -and $raw) {
            $state = ($raw -join "`n") | ConvertFrom-Json
            $names = @($state.tracks | ForEach-Object { $_.name })
            $opened = [string]$state.project_path
            if ([IO.Path]::GetFullPath($opened) -ne [IO.Path]::GetFullPath($project)) {
                throw "${Label}: runtime opened '$opened', expected '$project'"
            }
            if ($names -notcontains $marker) { throw "${Label}: marker track missing; tracks=$($names -join ', ')" }
            Write-Host "ok: ${Label}: opened $opened; tracks=$($names -join ', ')"
            return
        }
        Start-Sleep -Seconds 1
    }
    throw "${Label}: runtime did not report the project within 90s"
}

try {
    # Users open a single-file container: create an empty file first so --new-project
    # reserves it as a container (ADR-0108).
    New-Item -ItemType File -Path $project | Out-Null
    Invoke-Ctl @('launch', '--project', $project, '--new-project', '--no-audio', '--http-port', '0') | Out-Null
    Invoke-Ctl @('--project', $project, 'add-track', $marker) | Out-Null
    Invoke-Ctl @('--project', $project, 'save_project', '{}') | Out-Null
    Stop-Runtime
    $signature = [IO.File]::ReadAllBytes($project) | Select-Object -First 2
    if ($signature.Count -ne 2 -or $signature[0] -ne 0x50 -or $signature[1] -ne 0x4B) {
        throw "project file is not a container (no ZIP signature): $project"
    }
    Write-Host "ok: prepared container file $project"

    # Document path as the only argument; no --project.
    Invoke-Ctl @('launch', $project, '--no-audio', '--http-port', '0') | Out-Null
    Wait-ForProject 'headless positional argument'
    Stop-Runtime

    # 3. Open through the shell, as a double-click does.
    if ($Shell) {
        Start-Process -FilePath $project -ErrorAction Stop
        $found = $null
        $deadline = (Get-Date).AddSeconds(60)
        while (-not $found -and (Get-Date) -lt $deadline) {
            $found = Get-CimInstance Win32_Process -Filter "Name = 'float-desktop.exe'" |
                Where-Object { $_.ExecutablePath -eq $desktop -and $_.CommandLine -and $_.CommandLine.Contains($project) } |
                Select-Object -First 1
            if (-not $found) { Start-Sleep -Seconds 1 }
        }
        if (-not $found) {
            throw "opening $project through the shell did not start $desktop with the document path"
        }
        [void]$startedPids.Add([int]$found.ProcessId)
        Write-Host "ok: shell open started pid $($found.ProcessId): $($found.CommandLine)"
        Start-Sleep -Seconds 10
        $alive = Get-Process -Id $found.ProcessId -ErrorAction SilentlyContinue
        if (-not $alive) { throw "float-desktop (pid $($found.ProcessId)) exited within 10s of opening the document" }
        Write-Host 'ok: process still running 10s after the shell open'
        Stop-Process -Id $found.ProcessId -Force
    }
    Write-Host 'file association verified'
}
finally {
    # Stop only what this script started; never other Float DAW instances of the user.
    try {
        $runtimePid = Get-RuntimePid
        if ($runtimePid) { [void]$startedPids.Add($runtimePid) }
    } catch { Write-Verbose "could not read the runtime pid: $_" }
    foreach ($startedPid in $startedPids) {
        Stop-Process -Id $startedPid -Force -ErrorAction SilentlyContinue
    }
    foreach ($startedPid in $startedPids) {
        Get-Process -Id $startedPid -ErrorAction SilentlyContinue | ForEach-Object { [void]$_.WaitForExit(30000) }
    }
    [Environment]::SetEnvironmentVariable('FLOAT_CONFIG_DIR', $savedConfigDir, 'Process')
    [Environment]::SetEnvironmentVariable('FLOAT_WORK_DIR', $savedWorkDir, 'Process')
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
