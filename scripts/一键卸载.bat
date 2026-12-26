@echo off
chcp 65001 >nul
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0uninstall-plugin.ps1" -StopRunningServer
if errorlevel 1 (
    echo.
    echo [ERROR] Uninstall failed. Please review the message above.
)
echo.
pause
