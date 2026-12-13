# Builds the release folder and zip from built binaries:
#   tools\package-release.ps1 -Version 0.2.5 -ViceHook C:\vicehook [-Out dist]
# Expects target\release\{vimp,vimp-server,vimp-bot,vimp-introducer,vimp-masterlist}.exe, build\client\Release\vimp.asi, a ViceHook build
# with the overlay patch (third_party\vicehook-patches) in <ViceHook>\build\Release\ViceHook.dll, its loader
# (target ViceHookLoader) in <ViceHook>\build\Release\xinput1_4.dll, and libopus in third_party\opus.
# Writes <Out>\VI-MP-v<Version>-windows-x64\ and its .zip, and prints the
# SHA-256 of the zip and of every file in it (also saved as <Out>\SHA256SUMS.txt).
# The auto-updater (cli/src/update.rs) needs exactly this: one *-windows-x64.zip with vimp.exe inside one folder.
param(
  [Parameter(Mandatory)][string]$Version,
  [Parameter(Mandatory)][string]$ViceHook,
  [string]$Out = 'dist'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not [IO.Path]::IsPathRooted($Out)) { $Out = Join-Path $root $Out }
$name = "VI-MP-v$Version-windows-x64"
$dir = Join-Path $Out $name
$zip = "$dir.zip"
if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
if (Test-Path $zip) { Remove-Item -Force $zip }
New-Item -ItemType Directory -Force $dir, "$dir\licenses", "$dir\loader", "$dir\server\resources" | Out-Null

function Copy-Need($from, $to) {
  if (-not (Test-Path $from)) { throw "missing: $from" }
  Copy-Item $from $to
}

# Programs
Copy-Need "$root\target\release\vimp.exe" $dir
Copy-Need "$root\target\release\vimp-server.exe" $dir
Copy-Need "$root\packaging\server.cfg.example" $dir
Copy-Need "$root\target\release\vimp-bot.exe" $dir
Copy-Need "$root\target\release\vimp-introducer.exe" $dir
Copy-Need "$root\target\release\vimp-masterlist.exe" $dir
Copy-Need "$root\build\client\Release\vimp.asi" $dir
Copy-Need "$ViceHook\build\Release\ViceHook.dll" $dir
# ViceHook's loader, in its own folder: an xinput1_4.dll beside vimp.exe would be loaded by anything started from
# there. vimp.exe copies it beside the program of a layer that loads no mods by itself (docs/RUNTIMES.md).
Copy-Need "$ViceHook\build\Release\xinput1_4.dll" "$dir\loader"

# Settings and docs (text files with Windows line endings, as people open them in Notepad)
function Write-Crlf($from, $to, [hashtable]$replace = @{}) {
  if (-not (Test-Path $from)) { throw "missing: $from" }
  $text = [IO.File]::ReadAllText($from) -replace "`r`n", "`n"
  foreach ($k in $replace.Keys) { $text = $text.Replace($k, $replace[$k]) }
  [IO.File]::WriteAllText($to, ($text -replace "`n", "`r`n"), (New-Object Text.UTF8Encoding $false))
}
Write-Crlf "$root\client\vimp.ini.example" "$dir\vimp.ini.example"
Write-Crlf "$root\packaging\README-RELEASE.txt" "$dir\README-RELEASE.txt" @{ '@VERSION@' = $Version }
Write-Crlf "$root\LICENSE" "$dir\LICENSE"
Write-Crlf "$root\THIRD_PARTY.md" "$dir\THIRD_PARTY.md"

# Licences of what is inside
Write-Crlf "$ViceHook\LICENSE" "$dir\licenses\LICENSE-ViceHook.txt"
Write-Crlf "$ViceHook\NOTICE.md" "$dir\licenses\NOTICE-ViceHook.md"
$minhook = Get-ChildItem "$ViceHook\build\_deps" -Recurse -Filter LICENSE.txt -ErrorAction SilentlyContinue |
  Where-Object { $_.FullName -match 'minhook' } | Select-Object -First 1
if (-not $minhook) { throw "MinHook's LICENSE.txt not found under $ViceHook\build\_deps" }
Write-Crlf $minhook.FullName "$dir\licenses\LICENSE-MinHook.txt"
Write-Crlf "$root\third_party\opus\COPYING" "$dir\licenses\LICENSE-opus.txt"
foreach ($f in 'OFL-Barlow.txt', 'OFL-BarlowCondensed.txt', 'OFL-MrDafoe.txt') {
  Write-Crlf "$root\assets\fonts\$f" "$dir\licenses\$f"
}
# Licences of code copied into this program (THIRD_PARTY.md names them): every file of third_party\licenses
$copied = Get-ChildItem "$root\third_party\licenses" -File
if (-not $copied) { throw "no licence files in $root\third_party\licenses" }
foreach ($f in $copied) { Write-Crlf $f.FullName "$dir\licenses\$($f.Name)" }

# Example server: server.cfg, the default resources and the hello example
$cfg = [IO.File]::ReadAllText("$root\testdata\example\server.cfg") -replace "`r`n", "`n"
$cfg = $cfg -replace '(?m)^# Example: .*$', '# Example: vimp-server --cfg server\server.cfg --bind 0.0.0.0:7788'
[IO.File]::WriteAllText("$dir\server\server.cfg", ($cfg -replace "`n", "`r`n"), (New-Object Text.UTF8Encoding $false))
foreach ($resource in 'hello', 'sessionmanager', 'spawnmanager', 'hardcap', 'playerblips', 'admin', 'worldsync', 'wantedshare', 'revive', 'races') {
  $from = "$root\testdata\example\resources\$resource"
  Get-ChildItem $from -Recurse -File | ForEach-Object {
    $rel = $_.FullName.Substring($from.Length + 1)
    $to = Join-Path "$dir\server\resources\$resource" $rel
    New-Item -ItemType Directory -Force (Split-Path $to) | Out-Null
    Write-Crlf $_.FullName $to
  }
}

# Fingerprints for the client files the launcher copies into a game (cli/src/client_digest.rs).
$digestLines = @('# VI:MP: SHA-256 of client files beside vimp.exe. Checked before Connect; do not edit.')
foreach ($rel in @('vimp.asi', 'ViceHook.dll')) {
  $digestLines += "$((Get-FileHash (Join-Path $dir $rel) -Algorithm SHA256).Hash.ToLower())`t$rel"
}
$digestLines += "$((Get-FileHash (Join-Path $dir 'loader\xinput1_4.dll') -Algorithm SHA256).Hash.ToLower())`tloader/xinput1_4.dll"
[IO.File]::WriteAllLines((Join-Path $dir 'client.sha256'), $digestLines)

# Zip with the folder at its root (tar.exe makes standard zips with forward slashes)
Push-Location $Out
try { tar.exe -a -c -f "$name.zip" $name; if ($LASTEXITCODE) { throw "tar failed" } } finally { Pop-Location }

# Checksums
$lines = @()
$lines += "$((Get-FileHash $zip -Algorithm SHA256).Hash.ToLower())  $name.zip"
$lines += ''
$lines += "Files in the zip ($name/):"
$lines += ''
Get-ChildItem $dir -Recurse -File | Sort-Object { $_.FullName.Substring($dir.Length + 1).Replace('\', '/') } -Culture ([Globalization.CultureInfo]::InvariantCulture) | ForEach-Object {
  $rel = $_.FullName.Substring($dir.Length + 1).Replace('\', '/')
  $lines += "$((Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower())  $rel"
}
$sums = Join-Path $Out 'SHA256SUMS.txt'
[IO.File]::WriteAllLines($sums, $lines)
$lines | ForEach-Object { Write-Host $_ }
Write-Host "Release zip: $zip"
