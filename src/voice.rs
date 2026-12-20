//! Offline voice typing through Windows' built-in System.Speech recognizer, run in PowerShell.
//! It prints each recognized phrase on its own line; "##READY" once the mic is live, "##ERR:<msg>" if it cannot start.
use base64::Engine;
use serde_json::Value;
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

fn encode(script: &str) -> String {
    // -EncodedCommand takes base64 of UTF-16LE, so the script's quotes need no escaping.
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

/// The experimental Whisper sidecar, if it has been set up under %USERPROFILE%\.niktick-asr.
fn whisper() -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let root = std::path::PathBuf::from(std::env::var_os("USERPROFILE")?).join(".niktick-asr");
    let (py, script) = (root.join("venv\\Scripts\\python.exe"), root.join("niktick_listen.py"));
    (py.exists() && script.exists()).then_some((py, script))
}

/// Start listening. Read the child's stdout for recognized lines; kill the child to stop.
/// Uses the Whisper sidecar when it is installed, otherwise the built-in Windows recognizer.
pub fn spawn() -> std::io::Result<Child> {
    let mut cmd = match whisper() {
        Some((py, script)) => {
            let mut c = Command::new(py);
            c.arg(script);
            c
        }
        None => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encode(SCRIPT)]);
            c
        }
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
}

/// Enumerate and switch the Windows default recording device; System.Speech always uses that default.
const AUDIO: &str = r##"
$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.Encoding]::UTF8
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
namespace Nik {
  [ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] public class MMDeviceEnumerator {}
  [ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  public interface IMMDeviceEnumerator {
    [PreserveSig] int EnumAudioEndpoints(int dataFlow, int stateMask, out IMMDeviceCollection devices);
    [PreserveSig] int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice device);
  }
  [ComImport, Guid("0BD7A1BE-7A1A-44DB-8397-CC5392387B5E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  public interface IMMDeviceCollection { [PreserveSig] int GetCount(out int count); [PreserveSig] int Item(int index, out IMMDevice device); }
  [ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  public interface IMMDevice {
    [PreserveSig] int Activate(ref Guid iid, int ctx, IntPtr p, [MarshalAs(UnmanagedType.IUnknown)] out object iface);
    [PreserveSig] int OpenPropertyStore(int access, out IPropertyStore store);
    [PreserveSig] int GetId([MarshalAs(UnmanagedType.LPWStr)] out string id);
  }
  [ComImport, Guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  public interface IPropertyStore {
    [PreserveSig] int GetCount(out int count); [PreserveSig] int GetAt(int index, out PROPERTYKEY key);
    [PreserveSig] int GetValue(ref PROPERTYKEY key, out PROPVARIANT value);
  }
  [StructLayout(LayoutKind.Sequential)] public struct PROPERTYKEY { public Guid fmtid; public int pid; }
  [StructLayout(LayoutKind.Explicit)] public struct PROPVARIANT { [FieldOffset(0)] public short vt; [FieldOffset(8)] public IntPtr p; }
  [ComImport, Guid("870af99c-171d-4f9e-af0d-e63df40c2bc9")] public class CPolicyConfig {}
  [ComImport, Guid("f8679f50-850a-41cf-9c72-430f290290c8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  public interface IPolicyConfig {
    [PreserveSig] int GetMixFormat(string d, IntPtr f);
    [PreserveSig] int GetDeviceFormat(string d, bool def, IntPtr f);
    [PreserveSig] int ResetDeviceFormat(string d);
    [PreserveSig] int SetDeviceFormat(string d, IntPtr e, IntPtr m);
    [PreserveSig] int GetProcessingPeriod(string d, bool def, IntPtr a, IntPtr b);
    [PreserveSig] int SetProcessingPeriod(string d, IntPtr p);
    [PreserveSig] int GetShareMode(string d, IntPtr m);
    [PreserveSig] int SetShareMode(string d, IntPtr m);
    [PreserveSig] int GetPropertyValue(string d, bool fx, IntPtr k, IntPtr v);
    [PreserveSig] int SetPropertyValue(string d, bool fx, IntPtr k, IntPtr v);
    [PreserveSig] int SetDefaultEndpoint(string d, int role);
    [PreserveSig] int SetEndpointVisibility(string d, bool vis);
  }
  public static class Audio {
    static Guid NAME = new Guid("a45c254e-df1c-4efd-8020-67d146a850e0"); // PKEY_Device_FriendlyName
    public static void List() {
      var en = (IMMDeviceEnumerator)(new MMDeviceEnumerator());
      IMMDevice def; string defId = "";
      if (en.GetDefaultAudioEndpoint(1, 1, out def) == 0) def.GetId(out defId);
      IMMDeviceCollection col; en.EnumAudioEndpoints(1, 1, out col); // 1=eCapture, 1=DEVICE_STATE_ACTIVE
      int n; col.GetCount(out n);
      var rows = new System.Collections.Generic.List<string>();
      for (int i = 0; i < n; i++) {
        IMMDevice d; col.Item(i, out d); string id; d.GetId(out id);
        IPropertyStore ps; d.OpenPropertyStore(0, out ps);
        var key = new PROPERTYKEY(); key.fmtid = NAME; key.pid = 14;
        PROPVARIANT v; ps.GetValue(ref key, out v);
        string name = v.p != IntPtr.Zero ? Marshal.PtrToStringUni(v.p) : id;
        rows.Add("{\"id\":" + Esc(id) + ",\"name\":" + Esc(name) + ",\"default\":" + (id==defId?"true":"false") + "}");
      }
      Console.Out.WriteLine("[" + string.Join(",", rows) + "]");
    }
    public static void SetDefault(string id) {
      var pc = (IPolicyConfig)(new CPolicyConfig());
      for (int role = 0; role < 3; role++) { int hr = pc.SetDefaultEndpoint(id, role); if (hr != 0) throw new Exception("hr=" + hr); }
    }
    static string Esc(string s) {
      var sb = new System.Text.StringBuilder("\"");
      foreach (char c in s) { if (c=='"'||c=='\\') sb.Append('\\').Append(c); else if (c<' ') sb.Append(' '); else sb.Append(c); }
      return sb.Append('"').ToString();
    }
  }
}
"@
if ($op -eq 'set') { [Nik.Audio]::SetDefault($target) } else { [Nik.Audio]::List() }
"##;

fn run_audio(op: &str, target: &str) -> Result<String, String> {
    let script = format!("$op='{op}'; $target='{target}';\n{AUDIO}");
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encode(&script)])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).lines().next().unwrap_or("could not reach the audio devices.").to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Each recording device: its id, friendly name, and whether it is the current Windows default.
pub fn mics() -> Vec<(String, String, bool)> {
    let out = match run_audio("list", "") {
        Ok(out) => out,
        Err(_) => return vec![],
    };
    serde_json::from_str::<Value>(&out).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default().iter()
        .filter_map(|d| Some((d["id"].as_str()?.to_string(), d["name"].as_str()?.to_string(), d["default"].as_bool().unwrap_or(false))))
        .collect()
}

/// Make `id` the Windows default recording device, so System.Speech will listen to it.
pub fn set_mic(id: &str) -> Result<(), String> {
    run_audio("set", id).map(|_| ())
}
