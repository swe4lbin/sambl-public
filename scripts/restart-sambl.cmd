@echo off
rem Start or restart Sambl from this checkout: rebuild the UI and the
rem release binaries, stop the running window and daemon, start the daemon
rem through its supervisor (`sambl daemon start`), open the window.
rem
rem  - Release build (target\release): the debug daemon is 10-30x slower at
rem    JSON and rendering. docs/daemon-ops.md, "Release build".
rem  - The supervisor restarts a crashed or hung daemon; both log to
rem    `sambl daemon log` (%APPDATA%\sambl\logs\sambld-<key>.log).
rem  - Workers and orchestrators are resumed by the daemon after the restart.
rem  - Run it from anywhere (a desktop shortcut can point here). Never from a
rem    Sambl pane: it stops the daemon that pane runs on.
setlocal
title Sambl - restart
rem Windows tools by full path: a PATH with Git's usr\bin first would
rem otherwise pick GNU find/timeout, which take different arguments.
set "SYS=%SystemRoot%\System32"
set "PS=%SYS%\WindowsPowerShell\v1.0\powershell.exe"
for %%I in ("%~dp0..") do set "REPO=%%~fI"
set "BIN=%REPO%\target\release"

if defined SAMBL_AGENT_ID (
  echo Refusing to restart Sambl from inside a Sambl pane: this would stop the daemon the pane runs on.
  echo From a pane, run: sambl daemon restart --yes  ^(once the user approved^)
  exit /b 1
)

cd /d "%REPO%" || (echo Repo not found: %REPO% & pause & exit /b 1)

rem --- Build first: the running daemon keeps serving meanwhile ---
echo Building the UI...
pushd "%REPO%\packages\ui"
call pnpm build
if errorlevel 1 (
  echo.
  echo *** UI BUILD FAILED - the window keeps the previous UI build. ***
  echo.
  set "BUILD_FAILED=1"
)
popd

rem --- Stop the window and the daemon (their .exe files are locked while running) ---
echo Stopping the Sambl window and daemon (if running)...
"%SYS%\taskkill.exe" /IM sambl-shell.exe /F >nul 2>&1
rem A clean stop also ends the supervisor, so it does not restart the daemon.
if exist "%BIN%\sambl.exe" "%BIN%\sambl.exe" daemon stop
rem Whatever is left of this checkout's builds (a debug daemon, a bare
rem serve-http) is killed. Daemons built elsewhere (workers' and tests'
rem own target dirs) are left alone.
"%PS%" -NoProfile -Command "$own = { $_.Path -and $_.Path.StartsWith('%REPO%\target\', 'OrdinalIgnoreCase') }; Get-Process sambld,sambl-shell -ErrorAction SilentlyContinue | Where-Object $own | Stop-Process -Force -ErrorAction SilentlyContinue; $t=(Get-Date).AddSeconds(15); while ((Get-Process sambld,sambl-shell -ErrorAction SilentlyContinue | Where-Object $own) -and (Get-Date) -lt $t) { Start-Sleep -Milliseconds 200 }"

rem Agents run the sambl CLI from %BIN% even while the daemon is down, so
rem cargo cannot replace a running exe ("failed to remove file", os error
rem 5). A running exe can still be renamed: move each aside to *.exe.old
rem (the previous one, if no longer running, is deleted first).
for %%E in (sambl sambld sambl-shell) do (
  if exist "%BIN%\%%E.exe.old" del /f /q "%BIN%\%%E.exe.old" >nul 2>&1
  if exist "%BIN%\%%E.exe" if not exist "%BIN%\%%E.exe.old" ren "%BIN%\%%E.exe" "%%E.exe.old" >nul 2>&1
)

echo Building sambld, sambl and the Sambl window (release)...
cargo build --release -p sambl-daemon -p sambl-cli -p sambl-shell
if errorlevel 1 (
  echo.
  echo *** BUILD FAILED - starting the previous release build instead. ***
  echo.
  set "BUILD_FAILED=1"
)
rem A failed build leaves some exes unbuilt: put the previous ones back.
for %%E in (sambl sambld sambl-shell) do (
  if not exist "%BIN%\%%E.exe" if exist "%BIN%\%%E.exe.old" ren "%BIN%\%%E.exe.old" "%%E.exe" >nul 2>&1
)
if not exist "%BIN%\sambld.exe" (
  echo No release build at %BIN%\sambld.exe - cannot start.
  pause
  exit /b 1
)

rem --- Daemon, through its supervisor ---
rem Started from the profile folder so the daemon never holds this checkout
rem as its working directory.
cd /d "%USERPROFILE%"
echo Starting the Sambl daemon...
"%BIN%\sambl.exe" daemon start
if errorlevel 1 (
  echo.
  echo *** The Sambl daemon did not come up; see the lines above. ***
  pause
  exit /b 1
)

rem --- Window ---
if not exist "%BIN%\sambl-shell.exe" (
  echo No Sambl window build at %BIN%\sambl-shell.exe - cannot open it.
  pause
  exit /b 1
)
echo Opening the Sambl window...
start "" /d "%USERPROFILE%" "%BIN%\sambl-shell.exe"

echo.
echo Sambl is up. Daemon log: "%BIN%\sambl.exe" daemon log
if defined BUILD_FAILED (
  echo NOTE: a build failed - see the errors above; the previous build is running.
  pause
  exit /b 1
)
"%PS%" -NoProfile -Command "Start-Sleep 5"
