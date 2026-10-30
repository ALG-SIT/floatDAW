param([string]$Runtime = '')
$ErrorActionPreference = 'Stop'
$desktopRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (!$Runtime) { $Runtime = Join-Path $desktopRoot '../../target/debug/float-desktop.exe' }
if (!(Test-Path -LiteralPath $Runtime -PathType Leaf)) { throw 'Build float-desktop before starting the exhibition app.' }
Start-Process -FilePath $Runtime -ArgumentList '--exhibition' -WorkingDirectory $desktopRoot -WindowStyle Hidden | Out-Null
