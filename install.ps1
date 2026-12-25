# Ultra Karaoke installer (Windows x64):
#   irm https://raw.githubusercontent.com/nutthawutkongsopa/ultra-karaoke/master/install.ps1 | iex
# Installs the latest release (player, Utils and Video) for the current user (no admin) and starts the player.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue' # Invoke-WebRequest is much slower with the progress bar

$Repo = 'nutthawutkongsopa/ultra-karaoke'
$Dir = Join-Path $env:LOCALAPPDATA 'Programs\Ultra Karaoke'
$Exe = Join-Path $Dir 'ultra-karaoke.exe'

function Say($m) { Write-Host "==> $m" -ForegroundColor Cyan }

if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { throw "Only x64 builds are published (this is $env:PROCESSOR_ARCHITECTURE)." }

$tmp = Join-Path $env:TEMP ("ultra-karaoke-" + [guid]::NewGuid())
New-Item -ItemType Directory $tmp | Out-Null
try {
    $url = "https://github.com/$Repo/releases/latest/download/ultra-karaoke-windows-x86_64.zip"
    Say "Downloading $url"
    Invoke-WebRequest $url -OutFile "$tmp\ultra-karaoke.zip" -UseBasicParsing
    Expand-Archive "$tmp\ultra-karaoke.zip" "$tmp\new" -Force

    # Utils and Video may hold unsaved work: ask them to close, never force them.
    $tools = Get-Process ultra-karaoke-utils, ultra-karaoke-video -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$Dir\*" }
    if ($tools) {
        Say 'Closing Utils and Video'
        $tools | ForEach-Object { $_.CloseMainWindow() | Out-Null }
        for ($i = 0; $i -lt 20 -and ($tools | Get-Process -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 250 }
        if ($tools | Get-Process -ErrorAction SilentlyContinue) { throw 'Save your work and close Ultra Karaoke Utils and Video, then run this again.' }
    }

    # A running copy holds the exe open: close it, then replace it.
    $running = Get-Process ultra-karaoke -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Exe }
    if ($running) {
        Say 'Closing the running Ultra Karaoke'
        $running | ForEach-Object { $_.CloseMainWindow() | Out-Null }
        for ($i = 0; $i -lt 20 -and ($running | Get-Process -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 250 }
        $running | Get-Process -ErrorAction SilentlyContinue | Stop-Process -Force
    }

    Say "Installing to $Dir"
    New-Item -ItemType Directory $Dir -Force | Out-Null
    Copy-Item "$tmp\new\*" $Dir -Force
    if (-not (Get-Command ffmpeg -ErrorAction SilentlyContinue)) { Write-Warning 'ffmpeg not found: Utils and Video need it (winget install ffmpeg)' }
    # The uninstaller lives next to the program, so Settings > Apps can run it.
    Invoke-WebRequest "https://raw.githubusercontent.com/$Repo/master/uninstall.ps1" -OutFile (Join-Path $Dir 'uninstall.ps1') -UseBasicParsing
} finally {
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

# Start menu shortcuts.
foreach ($a in @(
    @('ultra-karaoke', 'Ultra Karaoke', 'MIDI karaoke player (EMK, NCN, KAR)'),
    @('ultra-karaoke-utils', 'Ultra Karaoke Utils', 'Remove vocals and time Thai lyrics'),
    @('ultra-karaoke-video', 'Ultra Karaoke Video', 'Export songs as karaoke videos'))) {
    $sc = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) "$($a[1]).lnk"))
    $sc.TargetPath = Join-Path $Dir "$($a[0]).exe"
    $sc.WorkingDirectory = $Dir
    $sc.IconLocation = Join-Path $Dir "$($a[0]).ico"
    $sc.Description = $a[2]
    $sc.Save()
}

# `ultra-karaoke` from a terminal: add the folder to the user PATH once.
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User'); if (-not $userPath) { $userPath = '' }
if (($userPath -split ';') -notcontains $Dir) {
    [Environment]::SetEnvironmentVariable('Path', (($userPath.TrimEnd(';'), $Dir) -join ';').TrimStart(';'), 'User')
    Say "Added $Dir to your PATH (open a new terminal to use 'ultra-karaoke')"
}

# Settings > Apps > Installed apps: list Ultra Karaoke with an Uninstall button (per user, no admin).
$version = try { (Invoke-RestMethod "https://api.github.com/repos/$Repo/releases/latest" -UseBasicParsing).tag_name.TrimStart('v') } catch { '' }
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\UltraKaraoke'
New-Item $key -Force | Out-Null
$size = [int]((Get-ChildItem $Dir | Measure-Object Length -Sum).Sum / 1KB)
$uninstall = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$Dir\uninstall.ps1`""
@{
    DisplayName = 'Ultra Karaoke'; DisplayIcon = (Join-Path $Dir 'ultra-karaoke.ico'); InstallLocation = $Dir
    UninstallString = "$uninstall -FromSettings"; QuietUninstallString = $uninstall
    URLInfoAbout = "https://github.com/$Repo"; HelpLink = "https://github.com/$Repo"
}.GetEnumerator() | ForEach-Object { Set-ItemProperty $key $_.Key $_.Value }
if ($version) { Set-ItemProperty $key DisplayVersion $version }
foreach ($n in 'NoModify', 'NoRepair') { New-ItemProperty $key $n -Value 1 -PropertyType DWord -Force | Out-Null }
New-ItemProperty $key EstimatedSize -Value $size -PropertyType DWord -Force | Out-Null

Say 'Starting Ultra Karaoke'
Start-Process $Exe
Say 'Done. Ultra Karaoke is in the Start menu. Press F12 in the program to add your song folders and SoundFont. Uninstall it from Settings > Apps.'
