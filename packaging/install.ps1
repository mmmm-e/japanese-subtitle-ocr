# Fetches what the app needs into its own folder: FFmpeg, Python and the packages for the models.
# Safe to run again: it only adds what is missing or has changed.
param([switch]$FFmpegOnly)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Split-Path $PSScriptRoot -Parent
Set-Location -LiteralPath $root
$tools = Join-Path $root '.tools'
New-Item -ItemType Directory -Force $tools | Out-Null

# Versions are fixed together with their checksums.
$ffmpeg = @{
    Name = 'FFmpeg 9.1'
    Url  = 'https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip'
    Hash = 'b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd'
}
$uv = @{
    Name = 'uv 0.14.0'
    Url  = 'https://github.com/astral-sh/uv/releases/download/0.14.0/uv-x86_64-pc-windows-msvc.zip'
    Hash = '4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f'
}

function Say($text) { Write-Host ''; Write-Host "== $text" -ForegroundColor Cyan }

# Unpacks a download into a new folder below .tools and returns it.
function Get-Tool($tool) {
    $folder = Join-Path $tools $tool.Hash.Substring(0, 12)
    if (Test-Path -LiteralPath $folder) { return $folder }
    $zip = "$folder.zip"
    Invoke-WebRequest -UseBasicParsing -Uri $tool.Url -OutFile $zip
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
    if ($hash -ne $tool.Hash) {
        Remove-Item -LiteralPath $zip
        throw "$($tool.Name): 받은 파일이 알려진 파일과 다릅니다. 잠시 뒤 다시 실행하세요."
    }
    # The final name appears only once everything is unpacked.
    $part = "$folder.part"
    if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Recurse }
    Expand-Archive -LiteralPath $zip -DestinationPath $part
    Move-Item -LiteralPath $part -Destination $folder
    Remove-Item -LiteralPath $zip
    return $folder
}

function Invoke-Uv {
    & $uvExe @args
    if ($LASTEXITCODE) { throw "설치 명령이 실패했습니다: uv $args" }
}

# Whether this environment starts and has the right Python. Moving the folder breaks it.
function Test-Environment($name) {
    $python = Join-Path $root "$name\Scripts\python.exe"
    if (-not (Test-Path -LiteralPath $python)) { return $false }
    try { & $python -c 'import sys; sys.exit(sys.version_info[:2] != (3, 12))' } catch { return $false }
    return $LASTEXITCODE -eq 0
}

function Install-Environment($name, $requirements) {
    if (-not (Test-Environment $name)) { Invoke-Uv venv --python '3.12' --allow-existing $name }
    $python = "$name\Scripts\python.exe"
    Invoke-Uv pip install --python $python torch==2.11.0 torchvision==0.26.0 --index-url https://download.pytorch.org/whl/cu128
    Invoke-Uv pip install --python $python -r "worker\$requirements.txt" -c "worker\$requirements-lock.txt"
}

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    Say 'FFmpeg 준비 (약 120MB)'
    # Windows looks for programs beside the app first.
    $folder = Get-Tool $ffmpeg
    foreach ($program in 'ffmpeg.exe', 'ffprobe.exe') {
        $found = Get-ChildItem -LiteralPath $folder -Recurse -Filter $program | Select-Object -First 1
        Copy-Item -LiteralPath $found.FullName -Destination $root -Force
    }
    if ($FFmpegOnly) { return }

    Say 'Python 준비'
    $uvExe = Join-Path (Get-Tool $uv) 'uv.exe'
    # Everything stays in this folder: no registry entries, no changes to an installed Python.
    $env:UV_NO_CONFIG = '1'
    $env:UV_CACHE_DIR = Join-Path $tools 'cache'
    $env:UV_PYTHON_INSTALL_DIR = Join-Path $tools 'python'
    $env:UV_PYTHON_PREFERENCE = 'only-managed'
    $env:UV_PYTHON_INSTALL_BIN = '0'
    $env:UV_PYTHON_INSTALL_REGISTRY = '0'

    Say 'Hayai·PaddleOCR-VL용 패키지 설치 (약 3GB, 인터넷 속도에 따라 오래 걸립니다)'
    Install-Environment '.venv-vl' 'requirements-vl'
    Say 'Manga OCR용 패키지 설치'
    Install-Environment '.venv' 'requirements'
    # Both environments keep their files; an interrupted run goes on from here instead.
    Invoke-Uv cache clean

    Say '확인'
    $check = "import torch; print(torch.cuda.get_device_name(0) if torch.cuda.is_available() else '')"
    $gpu = & "$root\.venv-vl\Scripts\python.exe" -c $check
    if ($LASTEXITCODE) {
        throw 'PyTorch를 실행하지 못했습니다. https://aka.ms/vs/17/release/vc_redist.x64.exe (Microsoft Visual C++ 재배포 가능 패키지)를 받아 설치한 뒤 다시 실행하세요.'
    }
    if ($gpu) { Write-Host "그래픽카드를 사용합니다: $gpu" }
    else { Write-Host 'NVIDIA 그래픽카드를 찾지 못해 CPU로 처리합니다. 느리지만 쓸 수 있습니다. 카드가 있다면 드라이버를 업데이트하세요.' }
    Write-Host ''
    Write-Host '설치가 끝났습니다. japanese-subtitle-ocr.exe를 실행하세요.' -ForegroundColor Green
}
catch {
    Write-Host ''
    Write-Host "설치하지 못했습니다: $_" -ForegroundColor Red
    Write-Host '인터넷 연결과 남은 디스크 공간을 확인하고 다시 실행하세요. 받은 데서부터 이어집니다.'
    exit 1
}
