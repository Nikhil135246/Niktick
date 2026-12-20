//! Reading the screen: what Windows knows about the item under the mouse, and a picture around it.
use base64::Engine;
use std::time::Duration;
use windows::core::Interface;
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{mouse_event, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetCursorInfo, GetForegroundWindow, GetWindow,
    GetWindowTextLengthW, GetWindowTextW, IsIconic, IsWindowVisible, LoadCursorW, PostMessageW, SetCursorPos, SetForegroundWindow,
    ShowWindow, CURSORINFO, GW_HWNDNEXT, IDC_IBEAM, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, WM_CLOSE};

const SHOT_W: i32 = 1200;
const SHOT_H: i32 = 800;

fn cut(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

fn control_type(id: i32) -> &'static str {
    const NAMES: [&str; 41] = ["Button", "Calendar", "CheckBox", "ComboBox", "Edit", "Hyperlink", "Image", "ListItem", "List", "Menu",
        "MenuBar", "MenuItem", "ProgressBar", "RadioButton", "ScrollBar", "Slider", "Spinner", "StatusBar", "Tab", "TabItem", "Text",
        "ToolBar", "ToolTip", "Tree", "TreeItem", "Custom", "Group", "Thumb", "DataGrid", "DataItem", "Document", "SplitButton",
        "Window", "Pane", "Header", "HeaderItem", "Table", "TitleBar", "Separator", "SemanticZoom", "AppBar"];
    usize::try_from(id - 50000).ok().and_then(|i| NAMES.get(i)).copied().unwrap_or("Item")
}

fn read_ui(x: i32, y: i32, out: &mut Vec<(String, String)>) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL)?;
        let mut control = ui.ElementFromPoint(POINT { x, y })?;
        let name = control.CurrentName()?.to_string();
        out.push(("Item".into(), format!("{} \"{}\"", control_type(control.CurrentControlType()?.0), cut(&name, 300))));
        let help = control.CurrentHelpText().map(|h| h.to_string()).unwrap_or_default();
        if !help.is_empty() {
            out.push(("Tooltip".into(), cut(&help, 300)));
        }
        let walker = ui.ControlViewWalker()?;
        let root = ui.GetRootElement()?;
        let mut window = control.clone();
        while let Ok(parent) = walker.GetParentElement(&window) {
            if ui.CompareElements(&parent, &root)?.as_bool() {
                break;
            }
            window = parent;
        }
        out.push(("Window".into(), cut(&window.CurrentName()?.to_string(), 200)));
        let raw = ui.RawViewWalker()?;
        for _ in 0..12 { // the selection usually belongs to a parent document
            if let Ok(pattern) = control.GetCurrentPattern(UIA_TextPatternId).and_then(|p| p.cast::<IUIAutomationTextPattern>()) {
                if let Ok(ranges) = pattern.GetSelection() {
                    let selected: Vec<String> = (0..ranges.Length()?)
                        .filter_map(|i| ranges.GetElement(i).and_then(|r| r.GetText(4000)).ok().map(|t| t.to_string())).collect();
                    let selected = selected.join("\n");
                    if !selected.trim().is_empty() {
                        out.push(("Selected text".into(), cut(&selected, 4000)));
                        return Ok(());
                    }
                }
            }
            match raw.GetParentElement(&control) {
                Ok(parent) => control = parent,
                Err(_) => return Ok(()),
            }
        }
    }
    Ok(())
}

/// read_ui, but a frozen app cannot freeze us.
pub fn ui_at(x: i32, y: i32) -> Vec<(String, String)> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = vec![];
        // apps expose broken accessibility data; the screenshot still works, so keep whatever was read
        let _ = read_ui(x, y, &mut out);
        let _ = send.send(out);
    });
    receive.recv_timeout(Duration::from_millis(1500)).unwrap_or_default()
}

/// JPEG around the mouse, with a red circle on it, as a data URL. Stays in memory.
pub fn screenshot(x: i32, y: i32) -> Option<String> {
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(screen);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: SHOT_W, biHeight: -SHOT_H, // top-down
                biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let picture = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok();
        let result = picture.and_then(|picture| {
            let old = SelectObject(memory, picture);
            let copied = BitBlt(memory, 0, 0, SHOT_W, SHOT_H, screen, x - SHOT_W / 2, y - SHOT_H / 2, SRCCOPY | CAPTUREBLT).is_ok();
            let pen = CreatePen(PS_SOLID, 4, COLORREF(0x0000FF));
            let old_pen = SelectObject(memory, pen);
            let old_brush = SelectObject(memory, GetStockObject(NULL_BRUSH));
            let (cx, cy) = (SHOT_W / 2, SHOT_H / 2);
            let _ = Ellipse(memory, cx - 22, cy - 22, cx + 22, cy + 22);
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts(bits as *const u8, (SHOT_W * SHOT_H * 4) as usize).to_vec();
            SelectObject(memory, old_brush);
            SelectObject(memory, old_pen);
            let _ = DeleteObject(pen);
            SelectObject(memory, old);
            let _ = DeleteObject(picture);
            copied.then_some(pixels)
        });
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        let mut jpeg = vec![];
        jpeg_encoder::Encoder::new(&mut jpeg, 85).encode(&result?, SHOT_W as u16, SHOT_H as u16, jpeg_encoder::ColorType::Bgra).ok()?;
        Some(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg)))
    }
}

const OUR_CLASS: &str = "NiktickPopup";

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The top-level window the user is looking at: the foreground one, or the next visible window when Niktick is in front.
fn active_window() -> HWND {
    unsafe {
        let fg = GetForegroundWindow();
        if !fg.0.is_null() && class_name(fg) != OUR_CLASS {
            return fg;
        }
        let mut h = fg;
        while !h.0.is_null() {
            match GetWindow(h, GW_HWNDNEXT) {
                Ok(next) if !next.0.is_null() => {
                    h = next;
                    if IsWindowVisible(h).as_bool() && GetWindowTextLengthW(h) > 0 && class_name(h) != OUR_CLASS {
                        return h;
                    }
                }
                _ => break,
            }
        }
        fg
    }
}

struct Hunt {
    want: String,
    hit: HWND,
}

unsafe extern "system" fn hunt_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let hunt = &mut *(lparam.0 as *mut Hunt);
    if IsWindowVisible(hwnd).as_bool() {
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut buf);
        let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]).to_lowercase();
        if n > 0 && title.contains(&hunt.want) && class_name(hwnd) != OUR_CLASS {
            hunt.hit = hwnd;
            return BOOL(0); // stop enumerating
        }
    }
    BOOL(1)
}

/// Bring an already-open window whose title contains `name` to the front. True if one was found.
pub fn activate(name: &str) -> bool {
    unsafe {
        let mut hunt = Hunt { want: name.trim().to_lowercase(), hit: HWND::default() };
        let _ = EnumWindows(Some(hunt_proc), LPARAM(&mut hunt as *mut _ as isize));
        if hunt.hit.0.is_null() {
            return false;
        }
        if IsIconic(hunt.hit).as_bool() {
            let _ = ShowWindow(hunt.hit, SW_RESTORE);
        } else {
            let _ = ShowWindow(hunt.hit, SW_SHOW);
        }
        let _ = SetForegroundWindow(hunt.hit);
        true
    }
}

/// Minimize, maximize, restore or close the window the user is looking at.
pub fn window_action(action: &str) -> Result<String, String> {
    unsafe {
        let hwnd = active_window();
        if hwnd.0.is_null() {
            return Err("there is no window to act on.".into());
        }
        match action {
            "minimize" => { let _ = ShowWindow(hwnd, SW_MINIMIZE); Ok("Minimized the window.".into()) }
            "maximize" => { let _ = ShowWindow(hwnd, SW_MAXIMIZE); Ok("Maximized the window.".into()) }
            "restore" => { let _ = ShowWindow(hwnd, SW_RESTORE); Ok("Restored the window.".into()) }
            "close" => { let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)); Ok("Closed the window.".into()) }
            _ => Err(format!("no window action called {action}.")),
        }
    }
}

/// Control types we are willing to click: Button, CheckBox, ComboBox, Hyperlink, ListItem, MenuItem, RadioButton, TabItem, TreeItem, SplitButton.
fn clickable(id: i32) -> bool {
    matches!(id, 50000 | 50002 | 50003 | 50005 | 50007 | 50011 | 50013 | 50019 | 50024 | 50031)
}

/// Depth-first walk collecting every clickable element with its name.
fn collect_clickable(walker: &IUIAutomationTreeWalker, element: &IUIAutomationElement,
                     out: &mut Vec<(String, IUIAutomationElement)>, budget: &mut i32) {
    if *budget <= 0 {
        return;
    }
    *budget -= 1;
    unsafe {
        if let (Ok(id), Ok(name)) = (element.CurrentControlType(), element.CurrentName()) {
            let name = name.to_string();
            if clickable(id.0) && !name.trim().is_empty() {
                out.push((name, element.clone()));
            }
        }
        let mut child = walker.GetFirstChildElement(element);
        while let Ok(c) = child {
            collect_clickable(walker, &c, out, budget);
            if *budget <= 0 {
                break;
            }
            child = walker.GetNextSiblingElement(&c);
        }
    }
}

fn click_inner(target: &str) -> Result<String, String> {
    let want = target.trim().to_lowercase();
    if want.is_empty() {
        return Err("say what to click.".into());
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).map_err(|e| e.message())?;
        let root = ui.ElementFromHandle(active_window()).map_err(|e| e.message())?;
        let walker = ui.ControlViewWalker().map_err(|e| e.message())?;
        let mut items = vec![];
        let mut budget = 3000; // large windows can hold thousands of elements; stop before we hang
        collect_clickable(&walker, &root, &mut items, &mut budget);
        let best = items.iter()
            .filter(|(name, _)| name.to_lowercase().contains(&want))
            .min_by_key(|(name, _)| if name.to_lowercase() == want { 0 } else { name.chars().count() });
        let Some((label, element)) = best else {
            let mut names: Vec<String> = items.iter().map(|(n, _)| n.clone()).collect();
            names.sort();
            names.dedup();
            names.truncate(40);
            return Err(if names.is_empty() {
                format!("nothing clickable called \u{201c}{target}\u{201d} is on the screen now.")
            } else {
                format!("I do not see \u{201c}{target}\u{201d}. These can be clicked: {}.", names.join(", "))
            });
        };
        let (label, element) = (label.clone(), element.clone());
        // Invoke is cleanest: it clicks most buttons, links and menu items without moving the mouse.
        if let Ok(invoke) = element.GetCurrentPattern(UIA_InvokePatternId).and_then(|p| p.cast::<IUIAutomationInvokePattern>()) {
            invoke.Invoke().map_err(|e| e.message())?;
            return Ok(format!("Clicked \u{201c}{label}\u{201d}."));
        }
        // Otherwise a real left click at its center, marked so our own mouse hook lets it through.
        let r = element.CurrentBoundingRectangle().map_err(|e| e.message())?;
        if r.right <= r.left || r.bottom <= r.top {
            return Err(format!("\u{201c}{label}\u{201d} is not visible to click."));
        }
        let _ = SetCursorPos((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, crate::OUR_CLICK);
        mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, crate::OUR_CLICK);
        Ok(format!("Clicked \u{201c}{label}\u{201d}."))
    }
}

/// Click a button, link or menu item in the front window by the text shown on it. On its own thread so a frozen app cannot freeze us.
pub fn click(target: &str) -> Result<String, String> {
    let target = target.to_string();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(click_inner(&target));
    });
    receive.recv_timeout(Duration::from_secs(4)).unwrap_or_else(|_| Err("the window did not respond.".into()))
}

fn screen_now_inner() -> String {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(ui) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_ALL) else { return String::new() };
        let Ok(root) = ui.ElementFromHandle(active_window()) else { return String::new() };
        let title = root.CurrentName().map(|n| n.to_string()).unwrap_or_default();
        let Ok(walker) = ui.ControlViewWalker() else { return String::new() };
        let mut items = vec![];
        let mut budget = 2000;
        collect_clickable(&walker, &root, &mut items, &mut budget);
        let mut names: Vec<String> = items.into_iter().map(|(n, _)| n).collect();
        names.dedup();
        names.truncate(40);
        format!("Window: {title}\nClickable: {}", names.join(", "))
    }
}

/// A fresh look at the window the user is on now: its title and what can be clicked. For follow-up questions after the screen changed.
pub fn screen_now() -> String {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(screen_now_inner());
    });
    receive.recv_timeout(Duration::from_millis(1500)).unwrap_or_default()
}

/// Many apps do not report selections, but nearly all show the I-beam over text.
pub fn is_text_cursor() -> bool {
    unsafe {
        let mut info = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
        GetCursorInfo(&mut info).is_ok() && LoadCursorW(None, IDC_IBEAM).is_ok_and(|ibeam| ibeam == info.hCursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clickable_types() {
        assert!(clickable(50000)); // Button
        assert!(clickable(50005)); // Hyperlink
        assert!(!clickable(50020)); // Text
    }

    #[test]
    #[ignore] // opens Calculator and clicks 5 + 3 =; watch it on screen: cargo test -- --ignored live_click
    fn live_click() {
        std::process::Command::new("cmd").args(["/c", "start", "calc"]).spawn().unwrap();
        std::thread::sleep(Duration::from_secs(2));
        for button in ["Five", "Plus", "Three", "Equals"] {
            println!("{button}: {:?}", click(button));
            std::thread::sleep(Duration::from_millis(400));
        }
    }
}
