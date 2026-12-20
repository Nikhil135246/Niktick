# Experimental voice (offline Whisper)

Niktick's built-in voice uses Windows' System.Speech, which is light but inaccurate and
English-only. This optional add-on replaces it with **Whisper `base`** running offline through
[faster-whisper] — much better accuracy, and it handles Hindi, English and Hinglish.

It is **experimental and fully removable**: all of it (Python venv + model, ~500 MB) lives in
`%USERPROFILE%\.niktick-asr`, nothing goes in the app binary, and Niktick only uses it if that
folder is present.

## Enable

```powershell
./asr/setup.ps1
```

Needs Python 3.9+ on PATH and internet for the one-time download. Then start Niktick — it detects
the folder and uses Whisper automatically. Press the mic, speak, and the recognized text appears in
the question box.

## Remove

Close Niktick, then delete the folder:

```powershell
Remove-Item "$env:USERPROFILE\.niktick-asr" -Recurse -Force
```

Niktick falls back to the built-in Windows recognizer; nothing else changes.

## Tuning

`niktick_listen.py` has a few constants near the top — `THRESH` (mic sensitivity) and
`END_SILENCE` (pause that ends a phrase). For a bigger accuracy jump at the cost of disk and CPU,
change `"base"` to `"small"` there and in `setup.ps1`.

[faster-whisper]: https://github.com/SYSTRAN/faster-whisper
