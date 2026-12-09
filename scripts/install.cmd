@echo off
rem One-click installer for agent-meituan CLI + Doubao skill.
rem Double-click this file, or run it from a terminal with optional args:
rem   install.cmd -SkipBuild
rem   install.cmd -Uninstall

setlocal
chcp 65001 >nul

set "PS_EXE=powershell"
where pwsh >nul 2>nul && set "PS_EXE=pwsh"

"%PS_EXE%" -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
set "EXIT_CODE=%ERRORLEVEL%"

echo.
if not "%EXIT_CODE%"=="0" (
    echo Installation failed with exit code %EXIT_CODE%.
) else (
    echo Done.
)

if "%~1"=="" pause
endlocal & exit /b %EXIT_CODE%