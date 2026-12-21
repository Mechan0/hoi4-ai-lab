@echo off
title HOI4 AI Lab
if exist "%~dp0hoi4-ai-lab\Cargo.toml" (
	cd /d "%~dp0hoi4-ai-lab"
) else if exist "%~dp0hoi4-ai-lab\hoi4-ai-lab.exe" (
	cd /d "%~dp0hoi4-ai-lab"
) else (
	cd /d "%~dp0"
)

if exist "hoi4-ai-lab.exe" (
	"hoi4-ai-lab.exe" %*
	if errorlevel 1 pause
	exit /b %errorlevel%
)

if exist "target\release\hoi4-ai-lab.exe" (
	"target\release\hoi4-ai-lab.exe" %*
	if errorlevel 1 pause
	exit /b %errorlevel%
)

where cargo >nul 2>nul
if errorlevel 1 (
	echo hoi4-ai-lab.exe was not found and Rust/Cargo is not installed.
	echo Install Rust from https://rustup.rs or place hoi4-ai-lab.exe in this folder.
	pause
	exit /b 1
)

echo Building hoi4-ai-lab (release)...
cargo build --release
if errorlevel 1 (
	pause
	exit /b 1
)

"target\release\hoi4-ai-lab.exe" %*
if errorlevel 1 pause
