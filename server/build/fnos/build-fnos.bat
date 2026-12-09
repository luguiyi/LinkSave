@echo off
rem ============================================================================
rem  build\fnos\build-fnos.bat - Build the fnOS (feiniu) .fpk application.
rem
rem  Mirrors SaveContinue's fnOS packaging:
rem    1) copy build\fnos\template into dist\fnos\linksave
rem    2) stamp build\version.txt into the manifest
rem    3) cross-compile linux/amd64 and linux/arm64 into app\server
rem    4) run fnpack to produce dist\fnos\linksave.fpk
rem
rem  One package carries both architectures (manifest platform=all); cmd\main
rem  chooses the binary at startup via `uname -m`.
rem
rem  Requirements:
rem    - Go toolchain
rem    - fnpack. Set FNPACK_BIN=<full path>, or place a fnpack binary under
rem      build\fnos\fnpack-*, or put fnpack.exe on PATH.
rem      Download: https://developer.fnnas.com/
rem
rem  Usage (from any directory):
rem      build\fnos\build-fnos.bat
rem
rem  Keep this file ASCII-only: cmd.exe reads .bat using the console code page.
rem ============================================================================
setlocal EnableExtensions
cd /d "%~dp0\..\.."
set "ROOT_DIR=%CD%"
set "OUT_DIR=dist\fnos"
set "SRC_DIR=%OUT_DIR%\linksave"
set "TPL=build\fnos\template"
set "APP_NAME=linksave"

set "VERSION="
if exist "build\version.txt" (
  for /f "usebackq delims=" %%V in ("build\version.txt") do if not defined VERSION set "VERSION=%%V"
)
if not defined VERSION (
  >&2 echo [FAIL] build\version.txt missing or empty
  exit /b 1
)
if "%VERSION:~0,1%"=="v" set "VERSION=%VERSION:~1%"

echo [BUILD] %APP_NAME% - fnOS fpk (x86 + arm in one package)
echo [INFO]  version %VERSION%
echo.

rem ---------------------------------------------------------------------------
rem 1) Lay out the package source tree.
rem ---------------------------------------------------------------------------
if exist "%SRC_DIR%" rmdir /s /q "%SRC_DIR%"
mkdir "%SRC_DIR%" 2>nul
echo [INFO]  template %TPL% -^> %SRC_DIR%
xcopy /E /I /Y /Q "%TPL%" "%SRC_DIR%" >nul
if errorlevel 1 (
  echo [FAIL] copying template failed
  exit /b 1
)

rem ---------------------------------------------------------------------------
rem 2) Stamp the version into the manifest. The Go helper preserves UTF-8
rem    Chinese text that cmd.exe would otherwise mangle.
rem ---------------------------------------------------------------------------
echo [INFO]  stamp manifest version
go run build\fnos\stamp-manifest.go "%SRC_DIR%\manifest"
if errorlevel 1 (
  echo [FAIL] stamping manifest version failed
  exit /b 1
)

rem ---------------------------------------------------------------------------
rem 3) Cross-compile both binaries. linksave-server is pure Go (modernc SQLite),
rem    so CGO is disabled and no cross toolchain is required.
rem ---------------------------------------------------------------------------
set "CGO_ENABLED=0"
set "GOOS=linux"

set "GOARCH=amd64"
echo [INFO]  compile linux/amd64
go build -trimpath -ldflags "-s -w -X github.com/luguiyi/linksave-server/internal/httpapi.Version=%VERSION%" -o "%SRC_DIR%\app\server\linksave-server-amd64" .\cmd\linksave-server
if errorlevel 1 (
  echo [FAIL] linux/amd64 build failed
  exit /b 1
)

set "GOARCH=arm64"
echo [INFO]  compile linux/arm64
go build -trimpath -ldflags "-s -w -X github.com/luguiyi/linksave-server/internal/httpapi.Version=%VERSION%" -o "%SRC_DIR%\app\server\linksave-server-arm64" .\cmd\linksave-server
if errorlevel 1 (
  echo [FAIL] linux/arm64 build failed
  exit /b 1
)

rem Install instructions and version stamp go next to the .fpk.
copy /Y "build\fnos\README.md" "%OUT_DIR%\INSTALL.md" >nul
copy /Y "build\version.txt" "%OUT_DIR%\VERSION.txt" >nul

rem ---------------------------------------------------------------------------
rem 4) Locate fnpack: FNPACK_BIN wins, then the vendored copy, then PATH.
rem ---------------------------------------------------------------------------
set "FNPACK=%FNPACK_BIN%"
if not defined FNPACK (
  for /f "delims=" %%F in ('dir /b /a-d "build\fnos\fnpack-*" 2^>nul') do if not defined FNPACK set "FNPACK=build\fnos\%%F"
)
if not defined FNPACK (
  where fnpack.exe >nul 2>&1
  if not errorlevel 1 (
    for /f "delims=" %%P in ('where fnpack.exe') do if not defined FNPACK set "FNPACK=%%P"
  )
)
if not defined FNPACK (
  echo.
  echo [FAIL] fnpack not found, cannot produce the .fpk.
  echo        Source tree is ready at %SRC_DIR%
  echo        Download: https://developer.fnnas.com/  ^(Windows build available^)
  echo        Or re-run with: set FNPACK_BIN=^<full path to fnpack.exe^>
  exit /b 1
)

echo.
echo [INFO]  packing with %FNPACK%
rem Resolve to an absolute path before changing directory, then let fnpack write
rem linksave.fpk into the repository root (its documented current-directory
rem behavior) and move it into dist\fnos.
for %%I in ("%FNPACK%") do set "FNPACK=%%~fI"
"%FNPACK%" build --directory "%SRC_DIR%"
if errorlevel 1 (
  echo [FAIL] fnpack build failed
  exit /b 1
)
if exist "linksave.fpk" move /Y "linksave.fpk" "%OUT_DIR%\" >nul
if not exist "%OUT_DIR%\linksave.fpk" if exist "%SRC_DIR%\linksave.fpk" move /Y "%SRC_DIR%\linksave.fpk" "%OUT_DIR%\" >nul
if not exist "%OUT_DIR%\linksave.fpk" (
  echo [FAIL] no linksave.fpk under %OUT_DIR%
  exit /b 1
)

echo.
echo ========================================
echo  fnOS fpk package ready
echo ========================================
dir /b "%OUT_DIR%\linksave.fpk"
echo.
echo  Install: fnOS desktop - App Center - Manual install - pick linksave.fpk.
echo  On first start the app creates server.env and credentials.txt in its
echo  persistent data directory; use the admin credentials from that file.
echo ========================================
