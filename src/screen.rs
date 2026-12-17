//! Reading the screen: what Windows knows about the item under the mouse, and a picture around it.
use base64::Engine;
use std::time::Duration;
use windows::core::Interface;
use windows::Win32::Foundation::{COLORREF, POINT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorInfo, LoadCursorW, CURSORINFO, IDC_IBEAM};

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

/// Many apps do not report selections, but nearly all show the I-beam over text.
pub fn is_text_cursor() -> bool {
    unsafe {
        let mut info = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
        GetCursorInfo(&mut info).is_ok() && LoadCursorW(None, IDC_IBEAM).is_ok_and(|ibeam| ibeam == info.hCursor)
    }
}
