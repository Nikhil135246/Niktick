@echo off
cd /d "%~dp0"
rem Runs minimised; close that window to quit.
start "Screen Assistant" /min uv run --script assistant.py
