@echo off
rem Start a second, completely separate copy of EvrLight Desktop on this
rem computer, for example to act as the buyer while the main copy sells.
rem
rem   tools\run-profile.cmd buyer
rem
rem The copy has its own settings, database, seed and credential-store
rem entries, and runs alongside the main copy. See docs\TESTING.md.
rem
rem This uses the development build in target\debug, which loads its interface
rem from the development server, so "npm run tauri dev" must be running. (With
rem a release build no script is needed: Settings has a button for it, and
rem "evrlight-desktop.exe --profile buyer" does the same.)
setlocal
if "%~1"=="" (
  echo Usage: %~nx0 ^<profile-name^>    e.g. %~nx0 buyer
  exit /b 1
)
set "ROOT=%~dp0.."
set "SRC=%ROOT%\target\debug\evrlight-desktop.exe"
if not exist "%SRC%" (
  echo No build found at "%SRC%". Run "npm run tauri dev" first.
  exit /b 1
)
set "DEST=%ROOT%\target\profiles"
if not exist "%DEST%" mkdir "%DEST%"
rem A private copy, so rebuilding the main copy is not blocked by this one.
copy /y "%SRC%" "%DEST%\evrlight-desktop-%~1.exe" >nul
if errorlevel 1 (
  echo Could not copy the program. Is the "%~1" profile already running?
  exit /b 1
)
set "EVRLIGHT_PROFILE=%~1"
start "" "%DEST%\evrlight-desktop-%~1.exe"
echo Started profile "%~1".
