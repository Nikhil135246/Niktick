//! What the LLM can do on the PC. Each action returns a short result, or an error that becomes "Failed: ...".
use crate::brain::{self, check_url, encode, find_app, load_memory, named_by_user};
use crate::http::{self, wide};
use serde_json::Value;
use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use std::path::Path;
use windows::core::{w, PCWSTR};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

const BROWSERS: [(&str, &str); 4] = [("brave", "brave.exe"), ("chrome", "chrome.exe"), ("edge", "msedge.exe"), ("firefox", "firefox.exe")];

/// Runs on a worker thread that has started COM.
pub fn run_tool(name: &str, arguments: &str, question: &str, memory: &Path) -> String {
    if name == "web_search" {
        return brain::web_search(arguments);
    }
    let result = serde_json::from_str::<Value>(arguments).map_err(|e| e.to_string()).and_then(|a| {
        let text = |key: &str| a[key].as_str().map(str::to_string).ok_or(format!("missing {key}"));
        match name {
            "remember" => brain::remember(memory, question, &text("key")?, &text("value")?),
            "open_app" => open_app(&text("name")?),
            "open_website" => open_website(question, &text("url")?, memory),
            "play_youtube" => play_youtube(&text("query")?, memory),
            "set_volume" => set_volume(a["percent"].as_f64().ok_or("missing percent")?, a["relative"].as_bool().unwrap_or(false)),
            "media_key" => media_key(&text("key")?),
            "click" => crate::screen::click(&text("target")?),
            "window" => crate::screen::window_action(&text("action")?),
            _ => Err(format!("there is no tool called {name}.")),
        }
    });
    result.unwrap_or_else(|e| format!("Failed: {e}"))
}

pub fn ask_user(text: &str) -> bool {
    let text = wide(text);
    unsafe {
        MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Niktick"),
                    MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_SETFOREGROUND | MB_TOPMOST) == IDYES
    }
}

fn shell_open(file: &str, arguments: Option<&str>) -> bool {
    let file = wide(file);
    let arguments = arguments.map(wide);
    let result = unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(file.as_ptr()), arguments.as_ref().map_or(PCWSTR::null(), |a| PCWSTR(a.as_ptr())),
                      PCWSTR::null(), SW_SHOWNORMAL)
    };
    result.0 as usize > 32
}

/// Open url in the browser the user told us about, or else the Windows default.
fn browse(url: &str, memory: &Path) -> Result<(), String> {
    let liked: String = load_memory(memory).into_iter().filter(|(k, _)| k.contains("browser")).map(|(_, v)| v.to_lowercase()).collect();
    let program = BROWSERS.iter().find(|(name, _)| liked.contains(name)).map(|(_, exe)| *exe);
    // check_url allows no spaces or quotes, so url stays one argument
    if program.is_some_and(|exe| shell_open(exe, Some(url))) || shell_open(url, None) {
        Ok(())
    } else {
        Err("Windows could not open the browser.".into())
    }
}

fn open_website(question: &str, url: &str, memory: &Path) -> Result<String, String> {
    let (url, host) = check_url(url)?;
    // A page or screen text could talk the model into a bad link, so check the ones the user did not name.
    if !named_by_user(&host, question) && !ask_user(&format!("Open this website?\n\n{}", url.chars().take(500).collect::<String>())) {
        return Err("the user said no.".into());
    }
    browse(&url, memory)?;
    Ok(format!("Opened {url}"))
}

fn play_youtube(query: &str, memory: &Path) -> Result<String, String> {
    let results = format!("https://www.youtube.com/results?search_query={}", encode(query));
    // shortcut: reads YouTube's page, which may change; then the results open instead. Use their API if that happens.
    let video = http::get(&results, &[("Accept-Language", "en")]).ok().and_then(|page| first_video(&page));
    let Some((id, title)) = video else {
        browse(&results, memory)?;
        return Ok("Opened the YouTube results, but could not pick a video. Please choose one.".into());
    };
    browse(&format!("https://www.youtube.com/watch?v={id}"), memory)?;
    Ok(format!("Opened the video \u{201c}{title}\u{201d}."))
}

/// The id and title of the first video (not an ad) on a YouTube results page.
fn first_video(page: &str) -> Option<(String, String)> {
    let after = page.split("\"videoRenderer\":{\"videoId\":\"").nth(1)?;
    let id: String = after.chars().take(11).collect();
    if id.len() != 11 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    let title = after.split("\"title\":{\"runs\":[{\"text\":").nth(1)?;
    let title: String = serde_json::Deserializer::from_str(title).into_iter::<String>().next()?.ok()?;
    Some((id, title))
}

/// Start menu name -> id.
fn installed_apps() -> Result<BTreeMap<String, String>, String> {
    let command = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; ConvertTo-Json @(Get-StartApps)";
    let found = std::process::Command::new("powershell").args(["-NoProfile", "-Command", command])
        .creation_flags(0x0800_0000) // no console window
        .output().map_err(|e| e.to_string())?;
    let apps: Vec<Value> = serde_json::from_slice(&found.stdout).map_err(|e| e.to_string())?;
    Ok(apps.iter().filter_map(|a| Some((a["Name"].as_str()?.to_string(), a["AppID"].as_str()?.to_string())))
        .filter(|(name, _)| !name.to_lowercase().contains("uninstall")).collect())
}

fn open_app(name: &str) -> Result<String, String> {
    // Switch to it if it is already running, instead of starting a second copy.
    if crate::screen::activate(name) {
        return Ok(format!("Switched to the open {name}."));
    }
    let apps = installed_apps()?;
    let found = find_app(name, apps.keys())
        .ok_or(format!("no app has '{name}' in its name. Try its full name, or open_website if it is a website."))?;
    if !shell_open(&format!("shell:AppsFolder\\{}", apps[found]), None) {
        return Err(format!("Windows could not start {found}."));
    }
    Ok(format!("Opened {found}."))
}

fn set_volume(percent: f64, relative: bool) -> Result<String, String> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.message())?;
        let speakers = devices.GetDefaultAudioEndpoint(eRender, eMultimedia).map_err(|e| e.message())?;
        let volume: IAudioEndpointVolume = speakers.Activate(CLSCTX_ALL, None).map_err(|e| e.message())?;
        let now = volume.GetMasterVolumeLevelScalar().map_err(|e| e.message())? as f64;
        let wanted = percent + if relative { now * 100.0 } else { 0.0 };
        volume.SetMasterVolumeLevelScalar((wanted.clamp(0.0, 100.0) / 100.0) as f32, std::ptr::null()).map_err(|e| e.message())?;
        volume.SetMute(wanted <= 0.0, std::ptr::null()).map_err(|e| e.message())?;
        let now = volume.GetMasterVolumeLevelScalar().map_err(|e| e.message())?;
        Ok(format!("The volume is now {:.0}%.", now * 100.0))
    }
}

fn media_key(key: &str) -> Result<String, String> {
    // shortcut: play_pause toggles, so "pause" starts paused music; use Windows media sessions if it matters.
    let code = match key { "play_pause" => 0xB3, "next" => 0xB0, "previous" => 0xB1, _ => return Err(format!("no key called {key}.")) };
    unsafe {
        keybd_event(code, 0, Default::default(), 0);
        keybd_event(code, 0, KEYEVENTF_KEYUP, 0);
    }
    Ok(format!("Pressed {}.", key.replace('_', "/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_page() {
        let page = r#"x"videoRenderer":{"videoId":"5gg17XXXiNo","thumbnail":{},"title":{"runs":[{"text":"Ruth B. - \"Dandelions\""}]}"#;
        assert_eq!(first_video(page), Some(("5gg17XXXiNo".into(), "Ruth B. - \"Dandelions\"".into())));
        assert_eq!(first_video("nothing here"), None);
    }

    #[test]
    #[ignore] // uses the internet and the speakers' volume setting: cargo test -- --ignored
    fn live_actions() {
        let page = http::get("https://www.youtube.com/results?search_query=dandelions+ruth+b", &[("Accept-Language", "en")]).unwrap();
        println!("youtube: {:?}", first_video(&page));
        assert!(first_video(&page).is_some());
        let apps = installed_apps().unwrap();
        println!("{} apps; calculator: {:?}", apps.len(), find_app("calculator", apps.keys()));
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        let now = set_volume(0.0, true).unwrap();
        println!("{now}");
        let level: f64 = now.trim_start_matches("The volume is now ").trim_end_matches("%.").parse().unwrap();
        println!("{}", set_volume(20.0, false).unwrap());
        println!("{}", set_volume(-5.0, true).unwrap());
        println!("back: {}", set_volume(level, false).unwrap());
    }
}
