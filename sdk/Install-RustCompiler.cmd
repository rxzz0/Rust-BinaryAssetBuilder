@echo off
setlocal
set "RA3_MODSTUDIO_INSTALLER=%~dp0Start-Ra3ModStudio.ps1"
set "RA3_MODSTUDIO_SDK=%~1"
if not defined RA3_MODSTUDIO_SDK set /p "RA3_MODSTUDIO_SDK=Enter the SDK folder that contains EALAModStudio.exe: "
if not defined RA3_MODSTUDIO_SDK exit /b 1
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "& $env:RA3_MODSTUDIO_INSTALLER -SdkRoot ($env:RA3_MODSTUDIO_SDK.Trim().Trim([char]34)) -InstallDefault"
set "RA3_MODSTUDIO_RESULT=%ERRORLEVEL%"
if "%RA3_MODSTUDIO_RESULT%"=="0" echo Update installed. You can now open EALAModStudio.exe.
if not "%RA3_MODSTUDIO_RESULT%"=="0" echo The SDK update failed.
if "%~1"=="" pause
exit /b %RA3_MODSTUDIO_RESULT%
