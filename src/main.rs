//! Niktick: hold the right mouse button on something, or press Ctrl+Space, and ask about it.
#![windows_subsystem = "windows"]
mod actions;
mod brain;
mod http;
mod screen;
mod voice;
use std::io::{BufRead, BufReader};

use brain::{first_message, load_memory, system_message, Llm, Out, DEFAULT_QUESTION, SETTINGS};
use http::wide;
use serde_json::{json, Value};
use std::cell::{Cell, UnsafeCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::ApplicationInstallationAndServicing::{ActivateActCtx, CreateActCtxW, ACTCTXW};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Controls::{SetWindowTheme, DRAWITEMSTRUCT, ODS_SELECTED};
use windows::Win32::UI::Controls::RichEdit::{PARAFORMAT, PARAFORMAT2, PFM_SPACEBEFORE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

// ---------- Look ----------

#[derive(Clone, Copy)]
struct Palette { bg: COLORREF, field: COLORREF, press: COLORREF, text: COLORREF, muted: COLORREF, accent: COLORREF, dark: bool }

const fn rgb(hex: u32) -> COLORREF {
    COLORREF(((hex & 0xff) << 16) | (hex & 0xff00) | ((hex >> 16) & 0xff))
}

const DARK: Palette = Palette { bg: rgb(0x202022), field: rgb(0x2d2d30), press: rgb(0x3f3f44), text: rgb(0xf5f5f7), muted: rgb(0xa6a6ad), accent: rgb(0x4c9dff), dark: true };
const LIGHT: Palette = Palette { bg: rgb(0xf7f7f8), field: rgb(0xffffff), press: rgb(0xdcdce0), text: rgb(0x1d1d1f), muted: rgb(0x66666b), accent: rgb(0x0063d1), dark: false };
const BODY: &str = "Segoe UI Variable Text";
const STRONG: &str = "Segoe UI Variable Text Semibold";
const ICONS: &str = "Segoe Fluent Icons";
const MIC_ICON: &str = "\u{e720}";
const GEAR_ICON: &str = "\u{e713}";
const MAX_LINES: i32 = 16;

/// The palette for the Windows light or dark setting, read each time so it follows changes.
fn colors() -> Palette {
    let mut light = 1u32;
    let mut size = 4u32;
    let found = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("AppsUseLightTheme"),
                     RRF_RT_REG_DWORD, None, Some((&mut light as *mut u32).cast()), Some(&mut size))
    };
    if found.is_ok() && light == 0 { DARK } else { LIGHT }
}

fn font(face: &str, points: i32, dpi: u32) -> HFONT {
    let face = wide(face);
    unsafe {
        CreateFontW(-(points * dpi as i32 / 72), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, 0, PCWSTR(face.as_ptr()))
    }
}

fn measure(font: HFONT, text: &str) -> SIZE {
    let text: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    unsafe {
        let dc = GetDC(None);
        let old = SelectObject(dc, font);
        let _ = GetTextExtentPoint32W(dc, &text, &mut size);
        SelectObject(dc, old);
        ReleaseDC(None, dc);
    }
    size
}

fn monitor_at(p: POINT) -> (RECT, u32) {
    unsafe {
        let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut _y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut _y);
        (info.rcMonitor, dpi)
    }
}

/// Round the corners and blend the title bar into the panel. Older Windows ignores this.
fn style_window(hwnd: HWND, c: Palette) {
    for (attribute, value) in [(20, c.dark as u32), (33, 2), (34, c.press.0), (35, c.bg.0), (36, c.muted.0)] {
        unsafe { let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(attribute), (&value as *const u32).cast(), 4); }
    }
}

fn animations_on() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&mut on as *mut BOOL).cast()), Default::default());
    }
    on.as_bool()
}

/// Put a window of this size beside the mouse, inside the screen the mouse is on.
fn place(hwnd: HWND, w: i32, h: i32, p: POINT) {
    let (area, _) = monitor_at(p);
    let left = (p.x + 16).min(area.right - w - 16).max(area.left);
    let top = if p.y + h + 80 < area.bottom { p.y + 16 } else { p.y - h - 60 }.max(area.top);
    unsafe { let _ = SetWindowPos(hwnd, HWND_TOPMOST, left, top, w, h, SWP_NOACTIVATE); }
}

fn today() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe { let _ = GetCursorPos(&mut p); }
    p
}

fn message(text: &str) {
    let text = wide(text);
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Niktick"), MB_ICONINFORMATION | MB_TOPMOST); }
}

/// Visual-style controls (the question box hint, modern buttons) without a resource compiler.
fn use_common_controls_6() {
    const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0"><dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency></assembly>"#;
    let path = std::env::temp_dir().join("niktick-controls.manifest");
    if std::fs::write(&path, MANIFEST).is_err() {
        return;
    }
    let source = wide(&path.to_string_lossy());
    let context = ACTCTXW { cbSize: std::mem::size_of::<ACTCTXW>() as u32, lpSource: PCWSTR(source.as_ptr()), ..Default::default() };
    unsafe {
        if let Ok(handle) = CreateActCtxW(&context) {
            let mut cookie = 0;
            let _ = ActivateActCtx(handle, &mut cookie);
        }
    }
}

// ---------- State ----------

const WM_EVENT: u32 = WM_APP + 1;
const WM_REPLAY: u32 = WM_APP + 2;
pub const OUR_CLICK: usize = 0x5C4EE4; // marks clicks we replay, so the hook lets them through
const HOLD_MS: u32 = 1000;

enum Event {
    Hold(POINT),
    Open { p: POINT, info: Vec<(String, String)>, image: Option<String>, listen: bool },
    Write { popup: u64, text: String, status: bool },
    Dictated { popup: u64, text: String },
    Done { popup: u64, messages: Vec<Value> },
}

static MAIN: AtomicIsize = AtomicIsize::new(0);

/// Hand work to the UI thread.
fn post(event: Event) {
    let event = Box::into_raw(Box::new(event));
    unsafe {
        if PostMessageW(HWND(MAIN.load(SeqCst) as _), WM_EVENT, WPARAM(0), LPARAM(event as isize)).is_err() {
            drop(Box::from_raw(event));
        }
    }
}

struct Bubble { hwnd: HWND, p: POINT, ask: bool, pressed: bool, label: String, colors: Palette, font: HFONT }

struct State {
    dir: PathBuf,
    llm: Arc<Llm>,
    settings: [bool; 4],
    popup: Option<Popup>,
    bubble: Option<Bubble>,
    next_id: u64,
    was_down: bool,
    down_on_text: bool,
    down_at: POINT,
    last_click: (POINT, Instant),
}

impl State {
    fn memory_file(&self) -> PathBuf { self.dir.join("memory.json") }
    fn settings_file(&self) -> PathBuf { self.dir.join("settings.json") }
}

/// Only the UI thread touches this. Window procedures re-enter each other, which a RefCell would not allow.
struct Global(UnsafeCell<Option<State>>);
unsafe impl Sync for Global {}
static STATE: Global = Global(UnsafeCell::new(None));

fn state() -> &'static mut State {
    unsafe { (*STATE.0.get()).as_mut().unwrap() }
}

fn popup() -> Option<&'static mut Popup> {
    state().popup.as_mut().filter(|p| !p.closed.load(SeqCst))
}

// ---------- Right-button hold (its own thread, so the UI never slows the mouse) ----------

#[derive(Clone, Copy, PartialEq)]
enum Hold { Idle, Waiting, Dragging, Held }

thread_local! {
    static HOLD: Cell<(Hold, usize, POINT)> = const { Cell::new((Hold::Idle, 0, POINT { x: 0, y: 0 })) };
    static HOOK_THREAD: Cell<u32> = const { Cell::new(0) };
}

/// mouse_event works on physical buttons, which left-handed users swap.
fn right_buttons() -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 { (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP) } else { (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP) }
}

fn replay(button: MOUSE_EVENT_FLAGS) {
    // a hook must not send input itself
    unsafe { let _ = PostThreadMessageW(HOOK_THREAD.get(), WM_REPLAY, WPARAM(button.0 as usize), LPARAM(0)); }
}

/// The press is kept back until we know what it is: a quick click or a drag is replayed, a hold never reaches the app.
fn keep_back(message: u32, p: POINT) -> bool {
    let (hold, timer, at) = HOLD.get();
    let (down, up) = right_buttons();
    match message {
        WM_RBUTTONDOWN => {
            let timer = unsafe { SetTimer(None, 0, HOLD_MS, None) };
            HOLD.set((Hold::Waiting, timer, p));
            true
        }
        WM_MOUSEMOVE if (p.x - at.x).abs() + (p.y - at.y).abs() > 10 => {
            unsafe { let _ = KillTimer(None, timer); }
            HOLD.set((Hold::Dragging, 0, at));
            replay(down);
            false
        }
        WM_RBUTTONUP if hold != Hold::Idle => {
            if hold == Hold::Waiting {
                unsafe { let _ = KillTimer(None, timer); }
                replay(down);
                replay(up);
            } else if hold == Hold::Dragging {
                replay(up);
            }
            HOLD.set((Hold::Idle, 0, at));
            true
        }
        _ => false,
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == 0 {
        let message = wparam.0 as u32;
        let event = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        if (message != WM_MOUSEMOVE || HOLD.get().0 == Hold::Waiting) && event.dwExtraInfo != OUR_CLICK && keep_back(message, event.pt) {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn hold_thread() {
    unsafe {
        HOOK_THREAD.set(GetCurrentThreadId());
        if SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0), 0).is_err() {
            return; // Ctrl+Space still works
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_REPLAY {
                mouse_event(MOUSE_EVENT_FLAGS(msg.wParam.0 as u32), 0, 0, 0, OUR_CLICK);
            } else if msg.message == WM_TIMER {
                let (hold, timer, p) = HOLD.get();
                if msg.wParam.0 == timer {
                    let _ = KillTimer(None, timer);
                    if hold == Hold::Waiting {
                        HOLD.set((Hold::Held, 0, p));
                        post(Event::Hold(p));
                    }
                }
            }
        }
    }
}

// ---------- Main window: hotkey, mouse watching, events ----------

fn is_ours(p: POINT) -> bool {
    let st = state();
    let root = unsafe { GetAncestor(WindowFromPoint(p), GA_ROOT) };
    st.popup.as_ref().is_some_and(|x| x.hwnd == root) || st.bubble.as_ref().is_some_and(|b| b.hwnd == root)
}

/// Offer the bubble after a drag that started on text, or a double-click, if those are switched on.
fn watch_mouse() {
    let st = state();
    let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000 != 0;
    if down == st.was_down {
        return;
    }
    st.was_down = down;
    let p = cursor();
    if is_ours(p) {
        return;
    }
    if down {
        hide_bubble();
        st.down_at = p;
        st.down_on_text = screen::is_text_cursor();
        return;
    }
    let far = |a: POINT, b: POINT, n| (a.x - b.x).abs() + (a.y - b.y).abs() > n;
    if far(p, st.down_at, 12) {
        if st.down_on_text && st.settings[brain::SELECT_TEXT] {
            show_bubble(p, None);
        }
        return;
    }
    let (before, when) = std::mem::replace(&mut st.last_click, (p, Instant::now()));
    let double = when.elapsed() < Duration::from_millis(unsafe { GetDoubleClickTime() } as u64);
    if st.settings[brain::DOUBLE_CLICK] && double && !far(p, before, 12) {
        show_bubble(p, None);
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => capture(cursor(), false),
        WM_TIMER => watch_mouse(),
        WM_EVENT => match *Box::from_raw(lparam.0 as *mut Event) {
            Event::Hold(p) => capture(p, state().settings[brain::MIC_ON_HOLD]),
            Event::Open { p, info, image, listen } => open_popup(p, info, image, listen),
            Event::Write { popup: id, text, status } => {
                if popup().is_some_and(|p| p.id == id) {
                    write(&text, if status { Tag::Status } else { Tag::Plain });
                }
            }
            Event::Dictated { popup: id, text } => {
                if let Some(p) = popup().filter(|p| p.id == id && p.voice) {
                    let now = edit_text(p.edit);
                    let joined = if now.trim().is_empty() { text } else { format!("{now} {text}") };
                    let w = wide(&joined);
                    let _ = SetWindowTextW(p.edit, PCWSTR(w.as_ptr()));
                    let end = joined.chars().count();
                    send(p.edit, 0x00B1, end, end as isize); // EM_SETSEL: caret to the end
                }
            }
            Event::Done { popup: id, messages } => {
                if let Some(p) = popup().filter(|p| p.id == id) {
                    let system = p.messages[0].clone(); // forgetting may have changed it meanwhile
                    p.messages = messages;
                    p.messages[0] = system;
                    p.busy = false;
                }
            }
        },
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

fn capture(p: POINT, listen: bool) {
    hide_bubble();
    close_popup();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50)); // let our own windows vanish from the screen first
        let image = screen::screenshot(p.x, p.y);
        let info = screen::ui_at(p.x, p.y);
        post(Event::Open { p, info, image, listen });
    });
}

// ---------- Ask bubble ----------

fn show_bubble(p: POINT, text: Option<&str>) {
    hide_bubble();
    let c = colors();
    let (_, dpi) = monitor_at(p);
    let px = |n: f64| (n * dpi as f64 / 96.0).round() as i32;
    let font = font(STRONG, 11, dpi);
    let label = text.unwrap_or("Ask").to_string();
    let size = measure(font, &label);
    let (w, h) = (size.cx + 2 * px(14.0), size.cy + 2 * px(6.0));
    let hwnd = unsafe {
        CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("NiktickBubble"), w!(""), WS_POPUP,
                        0, 0, w, h, None, None, None, None)
    };
    let Ok(hwnd) = hwnd else { return };
    state().bubble = Some(Bubble { hwnd, p, ask: text.is_none(), pressed: false, label, colors: c, font });
    place(hwnd, w, h, p);
    style_window(hwnd, c);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, 1, 4000, None);
    }
}

fn hide_bubble() {
    if let Some(b) = state().bubble.take() {
        unsafe {
            let _ = DestroyWindow(b.hwnd);
            let _ = DeleteObject(b.font);
        }
    }
}

unsafe extern "system" fn bubble_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(b) = state().bubble.as_mut().filter(|b| b.hwnd == hwnd) else { return DefWindowProcW(hwnd, msg, wparam, lparam) };
    match msg {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let brush = CreateSolidBrush(if b.pressed { b.colors.press } else { b.colors.bg });
            FillRect(dc, &rect, brush);
            let _ = DeleteObject(brush);
            SelectObject(dc, b.font);
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, if b.ask { b.colors.accent } else { b.colors.text });
            let mut label: Vec<u16> = b.label.encode_utf16().collect();
            DrawTextW(dc, &mut label, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            let _ = EndPaint(hwnd, &paint);
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize), // clicking keeps the selection in the other app
        WM_SETCURSOR if b.ask => { SetCursor(LoadCursorW(None, IDC_HAND).unwrap_or_default()); return LRESULT(1); }
        WM_LBUTTONDOWN if b.ask => { b.pressed = true; let _ = InvalidateRect(hwnd, None, false); } // answer the press at once
        WM_LBUTTONUP if b.ask => capture(b.p, true),
        WM_TIMER => hide_bubble(),
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

// ---------- Popup ----------

const EM_LINESCROLL: u32 = 0xB6;
const EM_REPLACESEL: u32 = 0xC2;
const EM_GETFIRSTVISIBLELINE: u32 = 0xCE;
const EM_SETREADONLY: u32 = 0xCF;
const ID_EDIT: usize = 1;
const ID_MIC: usize = 2;
const ID_GEAR: usize = 3;
const ID_OUTPUT: usize = 4;
const TIMER_FADE: usize = 1;
const TIMER_MIC: usize = 2;
const TIMER_VOICE: usize = 3;

struct Popup {
    hwnd: HWND,
    edit: HWND,
    gear: HWND,
    output: HWND,
    id: u64,
    closed: Arc<AtomicBool>,
    messages: Vec<Value>,
    info: Vec<(String, String)>,
    image: Option<String>,
    busy: bool,
    voice: bool,
    voice_child: Option<std::process::Child>,
    before: String,
    quiet_ms: u32,
    follow: bool, // keep the latest question at the top until the user scrolls
    answer_at: i32,
    status_shown: bool,
    output_shown: bool,
    focused: bool,
    alpha: f64,
    colors: Palette,
    dpi: u32,
    fonts: [HFONT; 3], // body, strong, icons
    field: HBRUSH,
    row: RECT,
    output_top: i32,
    pad: i32,
    line: i32,
    area: RECT,
}

#[derive(PartialEq, Clone, Copy)]
enum Tag { Plain, Question, Status }

/// What the popup is about, in a few words.
fn subject(info: &[(String, String)]) -> String {
    let get = |k: &str| info.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str()).unwrap_or("");
    let name = get("Item").split_once('"').map(|(_, n)| n.trim_end_matches('"')).unwrap_or("");
    let text = [get("Selected text"), name, get("Window"), "This area"].into_iter().find(|t| !t.is_empty()).unwrap();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 48 { text.chars().take(48).collect::<String>() + "\u{2026}" } else { text }
}

fn send(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(hwnd, msg, WPARAM(wparam), LPARAM(lparam)).0 }
}

fn child(parent: HWND, class: PCWSTR, style: WINDOW_STYLE, id: usize, font: HFONT) -> HWND {
    unsafe {
        let hwnd = CreateWindowExW(Default::default(), class, w!(""), WS_CHILD | style, 0, 0, 10, 10, parent, HMENU(id as _), None, None)
            .unwrap_or_default();
        send(hwnd, WM_SETFONT, font.0 as usize, 0);
        hwnd
    }
}

fn open_popup(p: POINT, info: Vec<(String, String)>, image: Option<String>, listen: bool) {
    close_popup();
    let st = state();
    let c = colors();
    let (area, dpi) = monitor_at(p);
    let px = |n: f64| (n * dpi as f64 / 96.0).round() as i32;
    let fonts = [font(BODY, 11, dpi), font(STRONG, 11, dpi), font(ICONS, 13, dpi)];
    let line = measure(fonts[0], "Ag").cy;
    let icon = measure(fonts[2], MIC_ICON);
    let (icon_w, icon_h) = (icon.cx + 2 * px(8.0), icon.cy + 2 * px(5.0));
    let edit_w = measure(fonts[0], "0").cx * 40;
    let row_w = 2 + 2 * px(10.0) + edit_w + 2 * icon_w;
    let row_h = 2 + 2 * px(5.0) + line.max(icon_h);
    let pad = px(14.0);
    let row = RECT { left: pad, top: px(12.0), right: pad + row_w, bottom: px(12.0) + row_h };
    st.next_id += 1;
    let memory = st.settings[brain::MEMORY].then(|| st.memory_file());
    let title = wide(&subject(&info));
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
    let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED;
    let created = unsafe { CreateWindowExW(ex, w!("NiktickPopup"), PCWSTR(title.as_ptr()), style, 0, 0, 10, 10, None, None, None, None) };
    let Ok(hwnd) = created else { return };
    let edit = child(hwnd, w!("EDIT"), WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32), ID_EDIT, fonts[0]);
    let button = WS_VISIBLE | WINDOW_STYLE(BS_OWNERDRAW as u32);
    let (mic, gear) = (child(hwnd, w!("BUTTON"), button, ID_MIC, fonts[2]), child(hwnd, w!("BUTTON"), button, ID_GEAR, fonts[2]));
    let output = child(hwnd, w!("RICHEDIT50W"),
                       WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32), ID_OUTPUT, fonts[0]);
    unsafe {
        let right = row.right - 1 - px(10.0);
        let icon_top = row.top + (row_h - icon_h) / 2;
        let _ = MoveWindow(gear, right - icon_w, icon_top, icon_w, icon_h, false);
        let _ = MoveWindow(mic, right - 2 * icon_w, icon_top, icon_w, icon_h, false);
        let edit_left = row.left + 1 + px(10.0);
        let _ = MoveWindow(edit, edit_left, row.top + (row_h - line) / 2, right - 2 * icon_w - edit_left, line, false);
        let hint = wide(if listen { "Speak, or type a question" } else { "Ask, or press Enter to explain this" });
        send(edit, 0x1501, 1, hint.as_ptr() as isize); // EM_SETCUEBANNER, shown while focused too
        for (control, class_cursor) in [(mic, true), (gear, true)] {
            if class_cursor { SetClassLongPtrW(control, GCLP_HCURSOR, LoadCursorW(None, IDC_HAND).map_or(0, |h| h.0 as isize)); }
        }
        let _ = SetWindowSubclass(edit, Some(edit_proc), ID_EDIT, 0);
        let _ = SetWindowSubclass(output, Some(output_proc), ID_OUTPUT, 0);
        send(output, WM_USER + 67, 0, c.bg.0 as isize); // EM_SETBKGNDCOLOR
        send(output, WM_USER + 69, 0, 0x40000); // EM_SETEVENTMASK: ENM_REQUESTRESIZE
        send(output, WM_USER + 72, 0, 0); // EM_SETTARGETDEVICE: wrap at the window edge
        if c.dark {
            let _ = SetWindowTheme(output, w!("DarkMode_Explorer"), PCWSTR::null());
        }
    }
    st.popup = Some(Popup {
        hwnd, edit, gear, output, id: st.next_id, closed: Arc::new(AtomicBool::new(false)),
        messages: vec![system_message(memory.as_deref(), &today())], info, image, busy: false, voice: false, voice_child: None, before: String::new(),
        quiet_ms: 0, follow: true, answer_at: 0, status_shown: false, output_shown: false, focused: false, alpha: 0.0, colors: c, dpi,
        fonts, field: unsafe { CreateSolidBrush(c.field) }, row, output_top: row.bottom + px(4.0), pad, line, area,
    });
    let size = window_size(row.right + pad, row.bottom + px(12.0));
    place(hwnd, size.0, size.1, p);
    style_window(hwnd, c);
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOW);
        mouse_event(MOUSE_EVENT_FLAGS(0), 0, 0, 0, OUR_CLICK); // Windows only lets the latest input sender take focus
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(edit);
        if animations_on() {
            SetTimer(hwnd, TIMER_FADE, 15, None);
        } else {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
        if listen {
            SetTimer(hwnd, TIMER_MIC, 300, None);
        }
    }
}

/// The outer size of a popup whose inside is this big.
fn window_size(w: i32, h: i32) -> (i32, i32) {
    let dpi = popup().map_or(96, |p| p.dpi);
    let mut rect = RECT { left: 0, top: 0, right: w, bottom: h };
    unsafe { let _ = AdjustWindowRectExForDpi(&mut rect, WS_POPUP | WS_CAPTION | WS_SYSMENU, false, WS_EX_TOOLWINDOW, dpi); }
    (rect.right - rect.left, rect.bottom - rect.top)
}

fn close_popup() {
    if let Some(mut p) = state().popup.take() {
        p.closed.store(true, SeqCst); // also stops the answer and any remaining actions
        if let Some(mut child) = p.voice_child.take() {
            let _ = child.kill();
        }
        unsafe {
            let _ = DestroyWindow(p.hwnd);
            for f in p.fonts {
                let _ = DeleteObject(f);
            }
            let _ = DeleteObject(p.field);
        }
    }
}

fn text_length(output: HWND) -> i32 {
    let request = [2u32 | 8, 1200]; // GTL_PRECISE | GTL_NUMCHARS, UTF-16
    send(output, WM_USER + 95, request.as_ptr() as usize, 0) as i32 // EM_GETTEXTLENGTHEX
}

fn select(output: HWND, from: i32, to: i32) {
    let range = [from, to];
    send(output, WM_USER + 55, 0, range.as_ptr() as isize); // EM_EXSETSEL
}

/// Space above the paragraphs from..to, in twips.
fn spacing(output: HWND, from: i32, to: i32, before: i32) {
    select(output, from, to);
    let format = PARAFORMAT2 { Base: PARAFORMAT { cbSize: std::mem::size_of::<PARAFORMAT2>() as u32, dwMask: PFM_SPACEBEFORE, ..Default::default() },
                               dySpaceBefore: before, ..Default::default() };
    send(output, WM_USER + 71, 0, &format as *const _ as isize); // EM_SETPARAFORMAT
    let end = text_length(output);
    select(output, end, end);
}

#[repr(C)]
struct CharFormat { size: u32, mask: u32, effects: u32, height: i32, offset: i32, color: COLORREF, charset: u8, pitch: u8, face: [u16; 32] }

/// Add to the current answer. A status line disappears when anything follows it.
fn write(text: &str, tag: Tag) {
    let Some(p) = popup() else { return };
    let o = p.output;
    if !p.output_shown {
        p.output_shown = true;
        p.answer_at = 0;
        unsafe { let _ = ShowWindow(o, SW_SHOW); }
    }
    send(o, EM_SETREADONLY, 0, 0);
    if tag == Tag::Status || p.status_shown {
        select(o, p.answer_at, text_length(o));
        let empty = [0u16];
        send(o, EM_REPLACESEL, 0, empty.as_ptr() as isize);
        p.status_shown = false;
    }
    let end = text_length(o);
    select(o, end, end);
    let mut face = [0u16; 32];
    for (i, c) in (if tag == Tag::Question { STRONG } else { BODY }).encode_utf16().take(31).enumerate() {
        face[i] = c;
    }
    let format = CharFormat {
        size: std::mem::size_of::<CharFormat>() as u32, mask: 0x2000_0000 | 0x8000_0000 | 0x4000_0000 | 1, // face, size, color, bold
        effects: 0, height: 11 * 20, offset: 0, color: if tag == Tag::Status { p.colors.muted } else { p.colors.text }, charset: 1, pitch: 0, face,
    };
    send(o, WM_USER + 68, 1, &format as *const _ as isize); // EM_SETCHARFORMAT on the selection
    let text = wide(text);
    send(o, EM_REPLACESEL, 0, text.as_ptr() as isize);
    // a gap above each question but the first
    spacing(o, end, text_length(o), 0);
    if tag == Tag::Question && end > 0 {
        spacing(o, end + 1, end + 1, 12 * 15);
    }
    send(o, EM_SETREADONLY, 1, 0);
    if tag == Tag::Status {
        p.status_shown = true;
    }
    if tag == Tag::Question {
        p.answer_at = text_length(o);
        p.follow = true;
    }
    fit();
    if let Some(p) = popup().filter(|p| p.follow) {
        let line = send(p.output, WM_USER + 54, 0, p.answer_at as isize) - 1; // EM_EXLINEFROMCHAR
        let first = send(p.output, EM_GETFIRSTVISIBLELINE, 0, 0);
        send(p.output, EM_LINESCROLL, 0, line.max(0) - first);
    }
}

fn status(text: &str) {
    write(text, Tag::Status);
}

static NEEDED_HEIGHT: AtomicI32 = AtomicI32::new(-1);

/// Grow with the answer, and stay on the screen.
fn fit() {
    let Some(p) = popup() else { return };
    NEEDED_HEIGHT.store(-1, SeqCst);
    send(p.output, WM_USER + 65, 0, 0); // EM_REQUESTRESIZE: the answer comes back as EN_REQUESTRESIZE
    let needed = NEEDED_HEIGHT.load(SeqCst);
    if needed < 0 {
        return;
    }
    let height = needed.clamp(p.line, MAX_LINES * p.line);
    let width = p.row.right - p.row.left - (12 * p.dpi as i32 / 96);
    unsafe { let _ = MoveWindow(p.output, p.pad, p.output_top, width, height, true); }
    let (w, h) = window_size(p.row.right + p.pad, p.output_top + height + p.pad);
    let mut rect = RECT::default();
    unsafe { let _ = GetWindowRect(p.hwnd, &mut rect); }
    let lowest = p.area.bottom - h - 60 * p.dpi as i32 / 96;
    let top = if rect.top > lowest { lowest.max(p.area.top) } else { rect.top };
    unsafe { let _ = SetWindowPos(p.hwnd, HWND_TOPMOST, rect.left, top, w, h, SWP_NOACTIVATE); }
}

fn scroll_page(down: bool) {
    if let Some(p) = popup() {
        p.follow = false;
        send(p.output, WM_VSCROLL, if down { 3 } else { 2 }, 0); // SB_PAGEDOWN, SB_PAGEUP
    }
}

fn edit_text(edit: HWND) -> String {
    let mut text = vec![0u16; 4000];
    let n = unsafe { GetWindowTextW(edit, &mut text) };
    String::from_utf16_lossy(&text[..n.max(0) as usize])
}

fn ask() {
    let st = state();
    let llm = st.llm.clone();
    let memory_file = st.memory_file();
    let memory_on = st.settings[brain::MEMORY];
    let Some(p) = popup() else { return };
    if p.busy {
        return;
    }
    let typed = edit_text(p.edit).trim().to_string();
    let question = if typed.is_empty() { DEFAULT_QUESTION.to_string() } else { typed };
    unsafe { let _ = SetWindowTextW(p.edit, w!("")); }
    let follow_up = p.messages.len() > 1; // the first message already carries the under-mouse context
    let content = if follow_up { json!(question) } else { first_message(&question, &p.info, p.image.take()) };
    p.messages.push(json!({"role": "user", "content": content}));
    let (id, closed, mut messages) = (p.id, p.closed.clone(), p.messages.clone());
    p.busy = true;
    write(&format!("{}{question}\n", if p.output_shown { "\n" } else { "" }), Tag::Question);
    status("Thinking\u{2026}");
    std::thread::spawn(move || {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        if follow_up {
            // The screen may have changed since the last turn (we clicked, opened something): give a fresh look.
            for m in messages.iter_mut() { // drop stale snapshots so only the latest one remains
                if let Some(s) = m["content"].as_str() {
                    if let Some(i) = s.find("\n\n[On screen now") {
                        m["content"] = json!(s[..i].to_string());
                    }
                }
            }
            let now = screen::screen_now();
            if !now.is_empty() {
                if let Some(last) = messages.last_mut() {
                    last["content"] = json!(format!("{question}\n\n[On screen now, for on-screen requests]\n{now}"));
                }
            }
        }
        let mut out = |o: Out| match o {
            Out::Text(text) => post(Event::Write { popup: id, text, status: false }),
            Out::Status(text) => post(Event::Write { popup: id, text, status: true }),
        };
        let mut run = |name: &str, args: &str| actions::run_tool(name, args, &question, &memory_file);
        let stopped = || closed.load(SeqCst);
        if let Err(failure) = brain::answer(&llm, &mut messages, &mut out, &stopped, &question, memory_on, &mut run) {
            post(Event::Write { popup: id, text: failure.message(), status: false });
        }
        post(Event::Done { popup: id, messages });
    });
}

/// Turn Windows' offline speech recognition on or off; recognized words go into the question box.
fn toggle_mic() {
    let Some(p) = popup() else { return };
    unsafe {
        if p.voice {
            if let Some(mut child) = p.voice_child.take() {
                let _ = child.kill();
            }
            p.voice = false;
            let _ = KillTimer(p.hwnd, TIMER_VOICE);
            let _ = InvalidateRect(GetDlgItem(p.hwnd, ID_MIC as i32).unwrap_or_default(), None, false); // mic icon back to normal
            return;
        }
        let _ = SetFocus(p.edit);
        let mut child = match voice::spawn() {
            Ok(child) => child,
            Err(e) => return status(&format!("Could not start voice input: {e}")),
        };
        let id = p.id;
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let line = line.trim();
                    if line.is_empty() || line == "##READY" {
                        continue; // the red mic icon already shows that we are listening
                    }
                    if let Some(err) = line.strip_prefix("##ERR:") {
                        post(Event::Write { popup: id, text: format!("Voice input could not start: {err}"), status: true });
                    } else {
                        post(Event::Dictated { popup: id, text: line.into() });
                    }
                }
            });
        }
        p.voice_child = Some(child);
        p.voice = true;
        p.before.clear();
        p.quiet_ms = 0;
        SetTimer(p.hwnd, TIMER_VOICE, 200, None);
        let _ = InvalidateRect(GetDlgItem(p.hwnd, ID_MIC as i32).unwrap_or_default(), None, false); // mic icon turns red
    }
}

/// Ask once dictated text has stopped changing for 2 seconds.
fn ask_after_pause() {
    let Some(p) = popup() else { return };
    let mut text = edit_text(p.edit);
    p.quiet_ms = if text == p.before { p.quiet_ms + 200 } else { 0 };
    if !text.trim().is_empty() && p.quiet_ms >= 600 && !p.busy { // Whisper phrases arrive complete, so only a short grace
        ask();
        text.clear();
    }
    if let Some(p) = popup() {
        p.before = text;
    }
}

fn show_settings() {
    let st = state();
    let Some(p) = popup() else { return };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (i, (_, label, _)) in SETTINGS.iter().enumerate() {
            let label = wide(label);
            let checked = if st.settings[i] { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(menu, MF_STRING | checked, 10 + i, PCWSTR(label.as_ptr()));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        // Microphone submenu: System.Speech listens to the Windows default, so picking one makes it the default.
        let mics = voice::mics();
        let labels: Vec<Vec<u16>> = mics.iter().map(|(_, name, _)| wide(name)).collect();
        if let Ok(sub) = CreatePopupMenu() {
            if mics.is_empty() {
                let _ = AppendMenuW(sub, MF_STRING | MF_GRAYED, 0, w!("No microphones found"));
            }
            for (i, (_, _, default)) in mics.iter().enumerate() {
                let checked = if *default { MF_CHECKED } else { MF_UNCHECKED };
                let _ = AppendMenuW(sub, MF_STRING | checked, 30 + i, PCWSTR(labels[i].as_ptr()));
            }
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, w!("Microphone"));
        }
        let _ = AppendMenuW(menu, MF_STRING, 20, w!("What you know about me\u{2026}"));
        let _ = AppendMenuW(menu, MF_STRING, 21, w!("Quit Niktick"));
        let mut rect = RECT::default();
        let _ = GetWindowRect(p.gear, &mut rect);
        let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, rect.left, rect.bottom, 0, p.hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        match choice {
            10..=13 => {
                st.settings[choice - 10] ^= true;
                if let Err(e) = brain::save_settings(&st.settings_file(), &st.settings) {
                    message(&format!("Could not save the setting: {e}"));
                }
            }
            20 => show_memory(),
            21 => PostQuitMessage(0),
            i if (30..30 + mics.len()).contains(&i) => {
                let (id, name, _) = &mics[i - 30];
                match voice::set_mic(id) {
                    Ok(()) => status(&format!("Microphone set to {name}. It is now Windows' default, so other apps use it too.")),
                    Err(e) => message(&format!("Could not switch microphone: {e}")),
                }
            }
            _ => {}
        }
        if let Some(p) = popup() {
            let _ = SetFocus(p.edit);
        }
    }
}

fn show_memory() {
    let file = state().memory_file();
    let facts: Vec<String> = load_memory(&file).iter().map(|(k, v)| format!("{k}: {v}")).collect();
    let Some(p) = popup() else { return };
    unsafe {
        if facts.is_empty() {
            MessageBoxW(p.hwnd, w!("Nothing saved yet. Tell me something, like \"I live in Pune\"."), w!("Niktick"), MB_ICONINFORMATION);
            return;
        }
        let text = wide(&format!("{}\n\nForget everything?", facts.join("\n")));
        if MessageBoxW(p.hwnd, PCWSTR(text.as_ptr()), w!("Niktick"), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) == IDYES {
            let _ = std::fs::remove_file(&file);
            if let Some(p) = popup() {
                p.messages[0] = system_message(None, &today());
            }
        }
    }
}

#[repr(C)]
struct RequestResize { hwnd: HWND, id: usize, code: u32, _padding: u32, rect: RECT } // NMHDR is 8-byte aligned

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(p) = popup().filter(|p| p.hwnd == hwnd) else { return DefWindowProcW(hwnd, msg, wparam, lparam) };
    let c = p.colors;
    match msg {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            for (r, color) in [(rect, c.bg), (p.row, if p.focused { c.accent } else { c.press })] {
                let brush = CreateSolidBrush(color);
                FillRect(dc, &r, brush);
                let _ = DeleteObject(brush);
            }
            let inner = RECT { left: p.row.left + 1, top: p.row.top + 1, right: p.row.right - 1, bottom: p.row.bottom - 1 };
            FillRect(dc, &inner, p.field);
            let _ = EndPaint(hwnd, &paint);
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as _);
            SetTextColor(dc, c.text);
            SetBkColor(dc, c.field);
            return LRESULT(p.field.0 as isize);
        }
        WM_DRAWITEM => {
            let item = &*(lparam.0 as *const DRAWITEMSTRUCT);
            let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
            let brush = CreateSolidBrush(if pressed { c.press } else { c.field });
            FillRect(item.hDC, &item.rcItem, brush);
            let _ = DeleteObject(brush);
            SelectObject(item.hDC, p.fonts[2]);
            SetBkMode(item.hDC, TRANSPARENT);
            let mic = item.CtlID as usize == ID_MIC;
            let color = if mic && p.voice { COLORREF(0x003C3CDC) } else if mic { c.accent } else { c.muted }; // red while listening
            SetTextColor(item.hDC, color);
            let mut glyph: Vec<u16> = (if mic { MIC_ICON } else { GEAR_ICON }).encode_utf16().collect();
            let mut rect = item.rcItem;
            DrawTextW(item.hDC, &mut glyph, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            return LRESULT(1);
        }
        WM_COMMAND => {
            let (id, code) = (wparam.0 & 0xffff, (wparam.0 >> 16) & 0xffff);
            match (id, code as u32) {
                (ID_MIC, BN_CLICKED) => toggle_mic(),
                (ID_GEAR, BN_CLICKED) => show_settings(),
                (ID_EDIT, EN_SETFOCUS | EN_KILLFOCUS) => {
                    p.focused = code as u32 == EN_SETFOCUS;
                    let _ = InvalidateRect(hwnd, Some(&p.row), false);
                }
                _ => {}
            }
        }
        WM_NOTIFY => {
            let note = &*(lparam.0 as *const RequestResize);
            if note.code == 0x701 { // EN_REQUESTRESIZE
                NEEDED_HEIGHT.store(note.rect.bottom - note.rect.top, SeqCst);
            }
        }
        WM_ACTIVATE if wparam.0 & 0xffff != 0 => { let _ = SetFocus(p.edit); } // when the popup is activated again
        WM_TIMER => match wparam.0 {
            TIMER_FADE => {
                p.alpha = (p.alpha + 0.15).min(1.0);
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), (p.alpha * 255.0) as u8, LWA_ALPHA);
                if p.alpha >= 1.0 { let _ = KillTimer(hwnd, TIMER_FADE); }
            }
            TIMER_MIC => { let _ = KillTimer(hwnd, TIMER_MIC); toggle_mic(); }
            TIMER_VOICE => ask_after_pause(),
            _ => {}
        },
        WM_CLOSE => close_popup(),
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
    if let Some(p) = popup() {
        match (msg, VIRTUAL_KEY(wparam.0 as u16)) {
            (WM_KEYDOWN, VK_RETURN) => { ask(); return LRESULT(0); }
            (WM_KEYDOWN, VK_ESCAPE) => { let _ = PostMessageW(p.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)); return LRESULT(0); }
            (WM_KEYDOWN, VK_PRIOR) => { scroll_page(false); return LRESULT(0); }
            (WM_KEYDOWN, VK_NEXT) => { scroll_page(true); return LRESULT(0); }
            (WM_CHAR, _) if [9, 13, 27].contains(&wparam.0) => return LRESULT(0), // Tab, Enter and Esc would only beep
            _ => {}
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn output_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_MOUSEWHEEL {
        if let Some(p) = popup() {
            p.follow = false;
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

// ---------- Start ----------

/// The folder with .env: next to the program, a folder above it (when built with cargo), or the current one.
fn find_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.ancestors().skip(1).take(4).find(|d| d.join(".env").exists()).map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

fn register(name: PCWSTR, proc: WNDPROC, background: Option<HBRUSH>) {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: proc, hInstance: GetModuleHandleW(None).unwrap_or_default().into(), lpszClassName: name,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), hbrBackground: background.unwrap_or_default(), ..Default::default()
        };
        RegisterClassW(&class);
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); // mouse and screenshot pixels must match
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        use_common_controls_6();
        let _ = LoadLibraryW(w!("Msftedit.dll")); // the answer area
    }
    let dir = find_dir();
    let env = brain::load_env(&dir.join(".env"));
    let get = |key: &str| std::env::var(key).ok().or_else(|| env.get(key).cloned()).unwrap_or_default();
    let missing: Vec<_> = ["LLM_BASE_URL", "LLM_MODEL", "LLM_API_KEY"].into_iter().filter(|k| get(k).is_empty()).collect();
    if !missing.is_empty() {
        message(&format!("Fill in {} in the .env file, then start again.", missing.join(", ")));
        return;
    }
    let llm = Arc::new(Llm { base: get("LLM_BASE_URL"), model: get("LLM_MODEL"), key: get("LLM_API_KEY") });
    let settings = brain::load_settings(&dir.join("settings.json"));
    unsafe {
        *STATE.0.get() = Some(State {
            dir, llm, settings, popup: None, bubble: None, next_id: 0, was_down: false, down_on_text: false,
            down_at: POINT::default(), last_click: (POINT::default(), Instant::now() - Duration::from_secs(60)),
        });
        register(w!("NiktickMain"), Some(main_proc), None);
        register(w!("NiktickBubble"), Some(bubble_proc), None);
        register(w!("NiktickPopup"), Some(popup_proc), None);
        let main = CreateWindowExW(Default::default(), w!("NiktickMain"), w!("Niktick"), Default::default(), 0, 0, 0, 0,
                                   HWND_MESSAGE, None, None, None).expect("main window");
        MAIN.store(main.0 as isize, SeqCst);
        if RegisterHotKey(main, 1, MOD_CONTROL | MOD_NOREPEAT, VK_SPACE.0 as u32).is_err() {
            message("Ctrl+Space is already in use. Is Niktick already running?");
            return;
        }
        std::thread::spawn(hold_thread);
        show_bubble(cursor(), Some("Ready. Hold the right mouse button on anything."));
        SetTimer(main, 1, 20, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
