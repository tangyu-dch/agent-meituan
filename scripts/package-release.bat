@echo off
rem One-click release packager for agent-meituan CLI + Doubao SKILL.md.
rem Double-click this file, or run from terminal with optional flags:
rem   scripts\package-release.bat              (build release + package full zip)
rem   scripts\package-release.bat -SkipBuild   (package existing release binary + SKILL.md)
rem   scripts\package-release.bat -SkillOnly   (package SKILL.md only)

setlocal
chcp 65001 >nul

set "PS_EXE=powershell"
where pwsh >nul 2>nul && set "PS_EXE=pwsh"

"%PS_EXE%" -NoProfile -ExecutionPolicy Bypass -File "%~dp0package-release.ps1" %*
set "EXIT_CODE=%ERRORLEVEL%"

echo.
if not "%EXIT_CODE%"=="0" (
    echo Packaging failed with exit code %EXIT_CODE%.
) else (
    echo Packaging succeeded. Output is in "%~dp0..\artifacts\".
)

if "%~1"=="" pause
endlocal & exit /b %EXIT_CODE%
