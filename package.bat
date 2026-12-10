@echo off
rem Builds the release exe and copies it to dist\ (keeps your existing region.txt / words.db there).
setlocal
cd /d "%~dp0"
call "%~dp0build.bat" build --release || (echo Build failed & exit /b 1)
if not exist dist mkdir dist
taskkill /F /IM game-translator.exe >nul 2>&1
copy /Y target\release\game-translator.exe dist\game-translator.exe >nul
if not exist dist\region.txt if exist region.txt copy region.txt dist\region.txt >nul
if not exist dist\words.db if exist words.db copy words.db dist\words.db >nul
echo.
echo Done: %~dp0dist\game-translator.exe
