@echo off
chcp 65001 >nul
cd /d "%~dp0"
if not exist "setup\install.ps1" (
  echo 압축을 먼저 모두 푼 다음, 푼 폴더에서 다시 실행하세요.
  pause
  exit /b 1
)
powershell -NoProfile -ExecutionPolicy Bypass -File "setup\install.ps1"
set result=%errorlevel%
echo.
pause
exit /b %result%
