//! Offline voice typing through Windows' built-in System.Speech recognizer, run in PowerShell.
//! It prints each recognized phrase on its own line; "##READY" once the mic is live, "##ERR:<msg>" if it cannot start.
use base64::Engine;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};

const SCRIPT: &str = r#"
$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.Encoding]::UTF8
try {
  Add-Type -AssemblyName System.Speech
  $r = New-Object System.Speech.Recognition.SpeechRecognitionEngine
  $r.SetInputToDefaultAudioDevice()
  $r.LoadGrammar((New-Object System.Speech.Recognition.DictationGrammar))
  [Console]::Out.WriteLine('##READY'); [Console]::Out.Flush()
  while ($true) {
    $res = $r.Recognize([TimeSpan]::FromSeconds(10))
    if ($res -and $res.Text) { [Console]::Out.WriteLine($res.Text); [Console]::Out.Flush() }
  }
} catch { [Console]::Out.WriteLine('##ERR:' + $_.Exception.Message); [Console]::Out.Flush() }
"#;

/// Start listening. Read the child's stdout for recognized lines; kill the child to stop.
pub fn spawn() -> std::io::Result<Child> {
    // -EncodedCommand takes base64 of UTF-16LE, so the script's quotes need no escaping.
    let utf16: Vec<u8> = SCRIPT.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
}
