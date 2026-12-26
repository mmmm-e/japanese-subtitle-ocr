#requires -Version 7
# Collects the built app and what it needs at runtime in outputs\japanese-subtitle-ocr-windows.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Split-Path $PSScriptRoot -Parent)
$out = 'outputs/japanese-subtitle-ocr-windows'
if (Test-Path $out) { throw "$out 폴더가 이미 있습니다. 옮기거나 지운 뒤 다시 실행하세요." }
New-Item -ItemType Directory "$out/worker", "$out/setup", "$out/licenses/fonts" | Out-Null

# Named one by one, so that nothing private from a working folder comes along.
$exe = Get-Item target/release/japanese-subtitle-ocr.exe
if ([Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($exe)) -match 'VCRUNTIME140') {
    throw 'exe에 Visual C++ 런타임이 들어 있지 않습니다. RUSTFLAGS에 -C target-feature=+crt-static을 넣고 다시 빌드하세요.'
}
Copy-Item $exe $out
foreach ($name in 'backends.py', 'detector.py', 'ocr_worker.py', 'outline.npz', 'requirements.txt',
    'requirements-lock.txt', 'requirements-vl.txt', 'requirements-vl-lock.txt') {
    Copy-Item "worker/$name" "$out/worker"
}
Copy-Item packaging/install.ps1 "$out/setup"
Copy-Item 'packaging/처음 한 번 설치.bat', 'packaging/사용 방법.txt', 'docs/사용설명서.md' $out
Copy-Item LICENSE, THIRD_PARTY.md "$out/licenses"
Copy-Item assets/fonts/*-OFL.txt "$out/licenses/fonts"

# The licences of the Rust libraries inside the exe.
$metadata = cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$text = foreach ($package in $metadata.packages | Where-Object source | Sort-Object name, version) {
    "==== $($package.name) $($package.version) — $($package.license)"
    Get-ChildItem (Split-Path $package.manifest_path) -File |
        Where-Object Name -Match '^(licen[cs]e|copying|notice|unlicense)' |
        ForEach-Object { "---- $($_.Name)"; Get-Content -Raw $_.FullName }
}
$text | Set-Content -Encoding utf8 "$out/licenses/rust.txt"
Write-Host "$out 폴더를 만들었습니다."
