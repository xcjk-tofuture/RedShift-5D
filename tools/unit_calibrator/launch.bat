@echo off
cd /d "%~dp0"
python calibrator_server.py --open %*
