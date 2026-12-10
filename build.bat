@echo off
rem Loads the MSVC environment (rustc may not find newer Visual Studio versions by itself),
rem then runs cargo with the given args, e.g.  build.bat build --release
set "PATH=%PATH%;%ProgramFiles(x86)%\Microsoft Visual Studio\Installer;%USERPROFILE%\.cargo\bin"
set "VS="
for /f "usebackq delims=" %%i in (`vswhere.exe -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VS=%%i"
if not defined VS (
  echo Could not find Visual Studio with the C++ build tools. Install "Desktop development with C++".
  exit /b 1
)
call "%VS%\VC\Auxiliary\Build\vcvars64.bat" >nul
cargo %*
