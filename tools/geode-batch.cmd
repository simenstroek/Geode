@echo off
rem Runs Geode headless and waits for it, so scripts get the exit code (geode.exe is a GUI program, which the shell does not wait for).
rem Usage: geode-batch.cmd graph.noisegraph --batch-out DIR --batch-dir SRC [options]
start "" /wait "%~dp0geode.exe" --headless %*
exit /b %errorlevel%
