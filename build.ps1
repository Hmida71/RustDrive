# Build RustDrive: release exe, portable folder and Inno Setup installer.
# Usage:  powershell -ExecutionPolicy Bypass -File build.ps1
# Optional Authenticode signing (removes "Unknown publisher" SmartScreen warning):
#   $env:RUSTDRIVE_SIGN_PFX="path\to\codesign.pfx"; $env:RUSTDRIVE_SIGN_PASS="..."
#   or $env:RUSTDRIVE_SIGN_THUMBPRINT="<cert-sha1-in-CurrentUser\My>"
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root

$mingw = Join-Path $env:USERPROFILE ".cargo\tools\mingw64\bin"
if (Test-Path $mingw) { $env:PATH = "$mingw;$env:PATH" }
if (-not (Get-Command gcc -ErrorAction SilentlyContinue)) {
    Write-Error "gcc not found (needed for c/wd_native.c). Install MinGW-w64 or put it in %USERPROFILE%\.cargo\tools\mingw64\bin."
}

function Find-SignTool {
    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $sdk = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending | Select-Object -First 1
    if ($sdk) { return $sdk.FullName }
    return $null
}

$signtool = Find-SignTool
$signArgs = @()
if ($signtool -and $env:RUSTDRIVE_SIGN_PFX -and (Test-Path $env:RUSTDRIVE_SIGN_PFX)) {
    $signArgs = @("sign", "/fd", "SHA256", "/tr", "http://timestamp.digicert.com", "/td", "SHA256", "/f", $env:RUSTDRIVE_SIGN_PFX)
    if ($env:RUSTDRIVE_SIGN_PASS) { $signArgs += @("/p", $env:RUSTDRIVE_SIGN_PASS) }
} elseif ($signtool -and $env:RUSTDRIVE_SIGN_THUMBPRINT) {
    $signArgs = @("sign", "/fd", "SHA256", "/tr", "http://timestamp.digicert.com", "/td", "SHA256", "/sha1", $env:RUSTDRIVE_SIGN_THUMBPRINT)
}

function Invoke-CodeSign([string]$target) {
    if ($signArgs.Count -gt 0 -and (Test-Path $target)) {
        Write-Host "Signing $target ..."
        & $signtool @signArgs $target
        if ($LASTEXITCODE -ne 0) { throw "signtool failed for $target" }
    }
}

Write-Host "== Building release =="
cargo build --release --bin rustdrive
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$stage = Join-Path $root "build-out"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item "target\release\rustdrive.exe" (Join-Path $stage "RustDrive.exe")
Invoke-CodeSign (Join-Path $stage "RustDrive.exe")
Copy-Item "assets\logo.ico" $stage
Copy-Item "assets\logo.png" $stage
# Full-disk mode support files: rclone + WinFsp installer.
$vendorStage = Join-Path $stage "vendor"
New-Item -ItemType Directory -Path $vendorStage -Force | Out-Null
foreach ($vf in @("rclone.exe", "winfsp.msi", "LICENSE-rclone.txt", "LICENSE-winfsp.txt")) {
    $src = Join-Path "vendor" $vf
    if (Test-Path $src) { Copy-Item $src (Join-Path $vendorStage $vf) } else { Write-Warning "Missing vendor\$vf - full drive mode will not work without it." }
}

$dist = Join-Path $root "dist"
if (Test-Path $dist) { Remove-Item $dist -Recurse -Force }
$portable = Join-Path $dist "RustDrive-Portable"
New-Item -ItemType Directory -Path $portable -Force | Out-Null
Copy-Item (Join-Path $stage "*") $portable -Recurse -Force
# Portable mode: data folder next to the exe (config, index, cache, logs).
New-Item -ItemType Directory -Path (Join-Path $portable "RustDrive-data") | Out-Null
Write-Host "Portable build: $portable"

$iscc = "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
if (-not (Test-Path $iscc)) {
    $cmd = Get-Command iscc -ErrorAction SilentlyContinue
    if ($cmd) { $iscc = $cmd.Source } else { $iscc = $null }
}
if ($iscc) {
    Write-Host "== Building installer =="
    if ($signArgs.Count -gt 0) {
        $isccSign = "`"$signtool`" " + (($signArgs | ForEach-Object { if ($_ -match '\s') { "`"$_`"" } else { $_ } }) -join " ") + " `$f"
        & $iscc "/DSignToolCmd=1" "/Srustdrive=$isccSign" "installer\RustDrive.iss"
    } else {
        & $iscc "installer\RustDrive.iss"
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $setupOut = Join-Path $dist "RustDrive-Setup.exe"
    Invoke-CodeSign $setupOut
    Write-Host "Installer: $setupOut"
} else {
    Write-Warning "Inno Setup 6 (ISCC.exe) not found - installer skipped. Install it from https://jrsoftware.org/isdl.php"
}
if ($signArgs.Count -eq 0) {
    Write-Host "Note: Builds are unsigned (set RUSTDRIVE_SIGN_PFX or RUSTDRIVE_SIGN_THUMBPRINT for Authenticode signing)."
}
# Keep the website download files in sync with this build.
$siteDown = Join-Path $root "site\download"
if (Test-Path (Join-Path $root "site")) {
    if (Test-Path $siteDown) { Remove-Item $siteDown -Recurse -Force }
    New-Item -ItemType Directory -Path $siteDown -Force | Out-Null
    $setup = Join-Path $dist "RustDrive-Setup.exe"
    if (Test-Path $setup) { Copy-Item $setup (Join-Path $siteDown "RustDrive-Setup.exe") -Force }
    $z = Join-Path $siteDown "RustDrive-Portable.zip"
    if (Test-Path $z) { Remove-Item $z -Force }
    Compress-Archive -Path $portable -DestinationPath $z
    Write-Host "Website downloads updated: $siteDown"
}
# Release checksums (SHA-256) so downloads can be verified.
$setup = Join-Path $dist "RustDrive-Setup.exe"
$zip = Join-Path $root "site\download\RustDrive-Portable.zip"
$sums = @()
if (Test-Path $setup) {
    $h = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
    $sums += "$h *RustDrive-Setup.exe"
}
if (Test-Path $zip) {
    $h = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    $sums += "$h *RustDrive-Portable.zip"
}
if ($sums.Count -gt 0) {
    $sumFile = Join-Path $dist "SHA256SUMS.txt"
    [System.IO.File]::WriteAllText($sumFile, ($sums -join "`n") + "`n", (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "Checksums: $sumFile"
    if (Test-Path (Join-Path $root "site\download")) {
        Copy-Item $sumFile (Join-Path $root "site\download\SHA256SUMS.txt") -Force
    }
}
Write-Host "Done."
