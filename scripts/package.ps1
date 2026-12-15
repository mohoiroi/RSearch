# RSearch Portable & Shortcut Packaging Script
# Usage: powershell -ExecutionPolicy Bypass -File .\scripts\package.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$distDir = Join-Path $root 'dist\RSearch'
$zipPath = Join-Path $root 'dist\RSearch-win64.zip'

# Configure local Rust toolchain if present
if (Test-Path 'D:\RustDev\rust-env\cargo\bin') {
    $env:CARGO_HOME = 'D:\RustDev\rust-env\cargo'
    $env:RUSTUP_HOME = 'D:\RustDev\rust-env\rustup'
    $env:PATH = "D:\RustDev\rust-env\cargo\bin;D:\RustDev\rust-env\mingw64\bin;$env:PATH"
}

Write-Host '[1/3] Building RSearch.exe (release)...' -ForegroundColor Cyan
Push-Location $root
try {
    cargo build --release -p rsearch-native
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

Write-Host '[2/3] Assembling dist\RSearch...' -ForegroundColor Cyan
if (Test-Path $distDir) { Remove-Item -Path $distDir -Recurse -Force }
New-Item -ItemType Directory -Path $distDir -Force | Out-Null

Copy-Item -Path (Join-Path $root 'target\release\RSearch.exe') -Destination (Join-Path $distDir 'RSearch.exe') -Force

@'
# Tao shortcut Start Menu + Desktop cho RSearch
param([switch]$InstallService)

$exe = Join-Path $PSScriptRoot 'RSearch.exe'
if (-not (Test-Path $exe)) { throw "Khong tim thay $exe" }

$ws = New-Object -ComObject WScript.Shell
$targets = @(
    (Join-Path ([Environment]::GetFolderPath('Desktop')) 'RSearch.lnk'),
    (Join-Path ([Environment]::GetFolderPath('Programs')) 'RSearch.lnk')
)
foreach ($lnkPath in $targets) {
    $sc = $ws.CreateShortcut($lnkPath)
    $sc.TargetPath = $exe
    $sc.WorkingDirectory = $PSScriptRoot
    $sc.IconLocation = "$exe,0"
    $sc.Description = 'RSearch - Tim kiem file & launcher sieu toc cho Windows'
    $sc.Save()
    Write-Host "Da tao shortcut: $lnkPath" -ForegroundColor Green
}

if ($InstallService) {
    Start-Process -FilePath $exe -ArgumentList '--install-service' -Verb RunAs -Wait
    Write-Host 'Da cai dat va khoi chay RSearchService.' -ForegroundColor Green
}
'@ | Set-Content -Path (Join-Path $distDir 'Install-Shortcuts.ps1') -Encoding UTF8

@'
RSearch — Tìm kiếm file NTFS & Launcher siêu tốc cho Windows 11
================================================================
- Mở nhanh: Alt + Space (đổi tự do trong Tùy chọn Ctrl + P)
- Xem trước QuickLook: Chọn tệp bằng ↑/↓ rồi bấm Space (hoặc Ctrl + Space / F3)
- Xem trước tích hợp: Alt + P
- Tìm web: g: <từ khóa>, yt: <từ khóa>, wiki: <từ khóa>, hoặc Shift + Enter
- Cài shortcut Desktop & Start Menu: chạy chuột phải -> Run with PowerShell file Install-Shortcuts.ps1
- Quản lý dịch vụ nền RSearchService: mở Tùy chọn (Ctrl + P) -> tab "Dịch vụ & Kính mờ"
'@ | Set-Content -Path (Join-Path $distDir 'README.txt') -Encoding UTF8

Write-Host '[3/4] Creating dist\RSearch-win64.zip...' -ForegroundColor Cyan
if (Test-Path $zipPath) { Remove-Item -Path $zipPath -Force }
Compress-Archive -Path (Join-Path $distDir '*') -DestinationPath $zipPath -CompressionLevel Optimal

Write-Host '[4/4] Generating dist\SHA256SUMS.txt...' -ForegroundColor Cyan
$exeHash = (Get-FileHash -Path (Join-Path $distDir 'RSearch.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
$zipHash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
$sumsPath = Join-Path $root 'dist\SHA256SUMS.txt'
@("$exeHash  RSearch.exe", "$zipHash  RSearch-win64.zip") | Set-Content -Path $sumsPath -Encoding ASCII

$sizeMb = [Math]::Round((Get-Item $zipPath).Length / 1MB, 2)
Write-Host "Done! Portable package: $zipPath ($sizeMb MB)" -ForegroundColor Green
Write-Host "SHA-256 manifest: $sumsPath" -ForegroundColor Green
