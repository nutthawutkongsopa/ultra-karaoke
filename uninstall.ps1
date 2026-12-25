# Ultra Karaoke uninstaller (Windows):
#   irm https://raw.githubusercontent.com/nutthawutkongsopa/ultra-karaoke/master/uninstall.ps1 | iex
# or from Settings > Apps > Installed apps > Ultra Karaoke > Uninstall (install.ps1 puts this file
# next to the program and registers it there).
# Undoes install.ps1: closes Ultra Karaoke, removes the program folder, the Start-menu shortcut, the
# PATH entry and the Settings > Apps entry. Settings (song list, mixer profiles) are kept unless you
# pass -Purge; your songs, SoundFonts and playlists are never removed. -DryRun only lists the steps:
#   & ([scriptblock]::Create((irm https://raw.githubusercontent.com/nutthawutkongsopa/ultra-karaoke/master/uninstall.ps1))) -Purge
# -FromSettings: run by Settings in its own console window, so wait for a key before it closes.
param([switch]$Purge, [switch]$DryRun, [switch]$FromSettings)
$ErrorActionPreference = 'Stop'

$Dir = Join-Path $env:LOCALAPPDATA 'Programs\Ultra Karaoke'
$Exe = Join-Path $Dir 'ultra-karaoke.exe'
$Lnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'Ultra Karaoke.lnk'
$AppData = Join-Path $env:APPDATA 'ultra-karaoke'
$Key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\UltraKaraoke'
# This file may sit in $Dir: don't hold the folder open while removing it.
Set-Location $env:TEMP
if ($FromSettings) { trap { Write-Host "Uninstall failed: $_" -ForegroundColor Red; Read-Host 'Press Enter to close'; exit 1 } }

function Say($m) { Write-Host "==> $m" -ForegroundColor Cyan }
function Step($what, [scriptblock]$do) { if ($DryRun) { Write-Host "would: $what" } else { Say $what; & $do } }

$installed = Get-Process ultra-karaoke -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Exe }
if ($installed) {
    Step 'Closing Ultra Karaoke' {
        $installed | ForEach-Object { $_.CloseMainWindow() | Out-Null }
        for ($i = 0; $i -lt 20 -and ($installed | Get-Process -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 250 }
        $installed | Get-Process -ErrorAction SilentlyContinue | Stop-Process -Force
    }
}

# Utils and Video: close them so their files are free.
$tools = Get-Process ultra-karaoke-utils, ultra-karaoke-video -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$Dir\*" }
if ($tools) { Step 'Closing Utils and Video' { $tools | Stop-Process -Force; Start-Sleep -Milliseconds 500 } }
foreach ($n in 'Ultra Karaoke Utils', 'Ultra Karaoke Video') {
    $l = Join-Path ([Environment]::GetFolderPath('Programs')) "$n.lnk"
    if (Test-Path $l) { Step "Removing the $n shortcut" { Remove-Item $l -Force } }
}

if (Test-Path $Dir) { Step "Removing $Dir" { Remove-Item $Dir -Recurse -Force } }
if (Test-Path $Lnk) { Step "Removing the Start-menu shortcut" { Remove-Item $Lnk -Force } }
if (Test-Path $Key) { Step "Removing Ultra Karaoke from Settings > Apps" { Remove-Item $Key -Recurse -Force } }

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User'); if (-not $userPath) { $userPath = '' }
$parts = $userPath -split ';'
if ($parts -contains $Dir) {
    Step "Removing $Dir from your PATH" {
        [Environment]::SetEnvironmentVariable('Path', (($parts | Where-Object { $_ -ne $Dir }) -join ';'), 'User')
    }
}

# The data folder can also hold the user's own Songs/SoundFont/PlayLists (eXtreme layout): only the
# program's own files go, and only with -Purge.
$own = @('library.db', 'icons') | ForEach-Object { Join-Path $AppData $_ } | Where-Object { Test-Path $_ }
if ($own) {
    if ($Purge) {
        Step "Removing settings in $AppData (library.db, icons)" {
            $own | Remove-Item -Recurse -Force
            if (-not (Get-ChildItem $AppData -Force)) { Remove-Item $AppData -Force }
            $cache = Join-Path $env:LOCALAPPDATA 'ultra-karaoke'  # kept YouTube videos
            if (Test-Path $cache) { Remove-Item $cache -Recurse -Force }
        }
    } else { Say "Kept your settings in $AppData (run with -Purge to remove them)" }
}
if ((Test-Path $AppData) -and -not $DryRun) { Say "Your songs, SoundFonts and playlists in $AppData were not touched" }

if (-not $DryRun) { Say 'Ultra Karaoke is uninstalled.' }
if ($FromSettings) { Write-Host ''; Read-Host 'Press Enter to close' | Out-Null }
