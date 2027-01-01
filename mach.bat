@echo off
setlocal

set "MACH_SCRIPT=%~dp0mach"

where py >nul 2>nul
if %ERRORLEVEL%==0 (
    py -3 -c "import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)" >nul 2>nul
    if %ERRORLEVEL%==0 (
        py -3 "%MACH_SCRIPT%" %*
        exit /b %ERRORLEVEL%
    )
)

where python >nul 2>nul
if %ERRORLEVEL%==0 (
    python -c "import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)" >nul 2>nul
    if %ERRORLEVEL%==0 (
        python "%MACH_SCRIPT%" %*
        exit /b %ERRORLEVEL%
    )
)

where python3 >nul 2>nul
if %ERRORLEVEL%==0 (
    python3 -c "import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)" >nul 2>nul
    if %ERRORLEVEL%==0 (
        python3 "%MACH_SCRIPT%" %*
        exit /b %ERRORLEVEL%
    )
)

echo error: Python 3.10+ is required to run mach. 1>&2
exit /b 1
