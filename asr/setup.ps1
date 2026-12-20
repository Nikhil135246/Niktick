# Experimental better voice for Niktick: offline Whisper (base) speech-to-text.
# Everything lives in %USERPROFILE%\.niktick-asr. Delete that folder to remove it completely.
# Needs Python 3.9+ on PATH and internet for the one-time download (~150 MB: deps + model).
$ErrorActionPreference = 'Stop'
$root = "$env:USERPROFILE\.niktick-asr"
New-Item -ItemType Directory -Force -Path $root | Out-Null

Write-Host "Creating virtual environment..."
python -m venv "$root\venv"
$py = "$root\venv\Scripts\python.exe"

Write-Host "Installing packages (faster-whisper, sounddevice, soundfile, numpy)..."
& $py -m pip install --upgrade pip -q
& $py -m pip install faster-whisper sounddevice soundfile numpy -q

Write-Host "Downloading the Whisper 'base' model (int8)..."
& $py -c "from faster_whisper import WhisperModel; WhisperModel('base', device='cpu', compute_type='int8', download_root=r'$root\models'); print('model ready')"

Copy-Item "$PSScriptRoot\niktick_listen.py" "$root\niktick_listen.py" -Force
Write-Host ""
Write-Host "Done. Niktick will use this automatically the next time you start it."
Write-Host "To remove it later: close Niktick, then delete  $root"
