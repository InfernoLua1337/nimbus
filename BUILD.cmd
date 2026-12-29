@echo off
setlocal
cd /d "%~dp0"
echo [1/2] Building Nimbus (release)...
cargo build --release -p rc-app --locked
if errorlevel 1 goto fail
echo [2/2] Building Nimbus-Setup.exe (Inno Setup)...
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\build_inno.ps1"
if errorlevel 1 goto fail
echo.
echo Build completed. See dist\Nimbus-Setup.exe
if "%CI%"=="" pause
exit /b 0
:fail
echo.
echo Build failed.
if "%CI%"=="" pause
exit /b 1
