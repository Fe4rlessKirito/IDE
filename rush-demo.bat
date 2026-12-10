@echo off
setlocal enableextensions

rem ---------------------------------------------------------------------------
rem  Launch Rush IDE with demo flags so every UI surface has content.
rem
rem    rush-demo.bat            full tour: a fake project, Home sessions, a rich
rem                             transcript, a memory vault and the review panel
rem                             (RUSH_DEMO_FULL)
rem    rush-demo.bat memory     one demo instead of the full tour, e.g. sets
rem                             RUSH_DEMO_MEMORY  (env names are case-insensitive)
rem
rem  A throwaway config dir is used so your real settings are left untouched.
rem ---------------------------------------------------------------------------

set "ROOT=%~dp0"
set "RUSH_CONFIG_DIR=%TEMP%\rush-demo-config"
set "RUSH_DEMO_FULL=1"

rem A single argument replaces the full tour with that one demo flag.
if not "%~1"=="" (
    set "RUSH_DEMO_FULL="
    set "RUSH_DEMO_%~1=1"
)

set "EXE=%ROOT%target\release\rush.exe"
if not exist "%EXE%" set "EXE=%ROOT%target\debug\rush.exe"
if not exist "%EXE%" (
    echo.
    echo   Rush is not built yet.
    echo   Build it first with:  cargo build --release -p ide-gui
    echo.
    pause
    exit /b 1
)

echo Launching: %EXE%
echo Config dir: %RUSH_CONFIG_DIR%
if defined RUSH_DEMO_FULL echo Demo flag: RUSH_DEMO_FULL=1
if not defined RUSH_DEMO_FULL echo Demo flag: RUSH_DEMO_%~1=1

rem `start` detaches the GUI so this console closes right away.
start "" "%EXE%"
endlocal
