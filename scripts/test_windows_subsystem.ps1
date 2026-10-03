<#
.SYNOPSIS
  Verify that the built release DAW uses the GUI subsystem and floatctl remains a CLI.
#>
[CmdletBinding()]
param(
    [string]$BinaryDir
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not $BinaryDir) {
    $BinaryDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'target/release'
}

function Assert-Subsystem {
    param([string]$Name, [uint16]$Expected)
    $path = Join-Path $BinaryDir $Name
    $bytes = [IO.File]::ReadAllBytes($path)
    if ($bytes.Length -lt 64 -or $bytes[0] -ne 0x4d -or $bytes[1] -ne 0x5a) {
        throw "$Name is not a PE executable."
    }
    $peOffset = [BitConverter]::ToInt32($bytes, 0x3c)
    if ($peOffset -lt 64 -or $peOffset -gt $bytes.Length - 94 -or
        [BitConverter]::ToUInt32($bytes, $peOffset) -ne 0x00004550) {
        throw "$Name has an invalid PE header."
    }
    # IMAGE_OPTIONAL_HEADER.Subsystem has the same offset in PE32 and PE32+.
    $actual = [BitConverter]::ToUInt16($bytes, $peOffset + 24 + 68)
    if ($actual -ne $Expected) {
        throw "$Name subsystem is $actual; expected $Expected. Rebuild the release binaries."
    }
    Write-Host "$Name subsystem=$actual OK"
}

Assert-Subsystem -Name 'float-desktop.exe' -Expected 2
Assert-Subsystem -Name 'floatctl.exe' -Expected 3
