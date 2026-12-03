@echo off
rem The weekly reinstall of the Sambl iPhone app (docs/mobile/install.md): double-click it, or run it
rem from cmd.exe. It builds the app on the Mac mini with the Personal Team signed in to Xcode there
rem and installs it on the iPhone connected to the Mac (node apps/mobile/scripts/mac-ios-build.mjs).
rem The build runs in a Terminal window on the Mac; keep the iPhone connected and unlocked.
cd /d "%~dp0..\..\.."
node apps\mobile\scripts\mac-ios-build.mjs --device --install %*
echo.
if errorlevel 1 (echo Reinstall FAILED, see above and docs\mobile\install.md, Troubleshooting.) else (echo Sambl is reinstalled on the iPhone for another 7 days.)
pause
