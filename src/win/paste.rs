//! Clipboard-preserving Windows paste (`Ctrl+V` / `Ctrl+Shift+V`).

use std::mem::size_of;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use arboard::SetExtWindows;
use color_eyre::eyre::{Result, WrapErr, eyre};
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::DataExchange::{CountClipboardFormats, GetClipboardSequenceNumber};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyExW, SendInput, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RWIN, VK_SHIFT, VK_V,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, SetForegroundWindow,
};

use super::hotkey::HEX_INJECTED;
use crate::config::PasteConfig;

const RETURN_TIMEOUT: Duration = Duration::from_millis(200);
const RETURN_POLL: Duration = Duration::from_millis(10);
const CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(500);
const REMOTE_DESKTOP_STEMS: &[&str] = &["mstsc", "msrdc"];
const REMOTE_DESKTOP_PASTE_DELAY: Duration = Duration::from_millis(400);
const REMOTE_DESKTOP_RESTORE_DELAY: Duration = Duration::from_secs(3);
const TERMINAL_STEMS: &[&str] = &[
    "windowsterminal",
    "wezterm-gui",
    "alacritty",
    "kitty",
    "mintty",
    "tabby",
    "hyper",
];
const SHELL_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "TopLevelWindowForOverflowXamlIsland",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureWindow {
    window: isize,
    pid: u32,
}

impl CaptureWindow {
    pub fn read() -> Option<Self> {
        unsafe {
            let window = GetForegroundWindow();
            if window.is_null() {
                return None;
            }
            let mut pid = 0_u32;
            GetWindowThreadProcessId(window, &mut pid);
            (pid != 0).then_some(Self {
                window: window as isize,
                pid,
            })
        }
    }
}

enum ClipboardSnapshot {
    Empty,
    Files(Vec<PathBuf>),
    Html { html: String, text: Option<String> },
    Image(arboard::ImageData<'static>),
    Text(String),
}

impl ClipboardSnapshot {
    fn read(clipboard: &mut arboard::Clipboard) -> Result<Self> {
        if let Ok(html) = clipboard.get().html() {
            return Ok(Self::Html {
                html,
                text: clipboard.get_text().ok(),
            });
        }
        if let Ok(text) = clipboard.get_text() {
            return Ok(Self::Text(text));
        }
        if let Ok(files) = clipboard.get().file_list()
            && !files.is_empty()
        {
            return Ok(Self::Files(files));
        }
        if let Ok(image) = clipboard.get().image() {
            return Ok(Self::Image(image));
        }
        if unsafe { CountClipboardFormats() } == 0 {
            return Ok(Self::Empty);
        }
        Err(eyre!("current clipboard format cannot be preserved"))
    }

    fn restore(self, clipboard: &mut arboard::Clipboard) -> Result<()> {
        match self {
            Self::Empty => clipboard.clear()?,
            Self::Files(files) => clipboard.set().file_list(&files)?,
            Self::Html { html, text } => clipboard.set().html(html, text)?,
            Self::Image(image) => clipboard.set_image(image)?,
            Self::Text(text) => clipboard.set_text(text)?,
        }
        Ok(())
    }
}

#[derive(Default)]
struct RestoreSlot {
    generation: u64,
    pending: Option<(u64, ClipboardSnapshot, u32)>,
}

impl RestoreSlot {
    fn register(&mut self, snapshot: Option<ClipboardSnapshot>, transcript_seq: u32) -> u64 {
        self.generation += 1;
        let generation = self.generation;
        self.pending = snapshot.map(|snap| (generation, snap, transcript_seq));
        generation
    }

    fn keep(&mut self) {
        self.generation += 1;
        self.pending = None;
    }

    fn take_if_valid(&mut self, generation: u64, current_seq: u32) -> Option<ClipboardSnapshot> {
        let (pending_gen, _, expected_seq) = self.pending.as_ref()?;
        if *pending_gen != generation || *expected_seq != current_seq {
            return None;
        }
        self.pending.take().map(|(_, snap, _)| snap)
    }
}

pub struct WindowsPaster {
    clipboard: arboard::Clipboard,
    restore: Arc<Mutex<RestoreSlot>>,
}

impl WindowsPaster {
    pub fn new() -> Result<Self> {
        Ok(Self {
            clipboard: arboard::Clipboard::new()
                .wrap_err("could not open the Windows clipboard")?,
            restore: Arc::new(Mutex::new(RestoreSlot::default())),
        })
    }

    pub fn deliver(
        &mut self,
        text: &str,
        return_to: Option<CaptureWindow>,
        cfg: &PasteConfig,
    ) -> Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        if cfg.copy_only {
            self.restore.lock().unwrap_or_else(|e| e.into_inner()).keep();
            self.clipboard
                .set()
                .text(text.to_string())
                .wrap_err("could not place transcript on clipboard")?;
            return Ok(());
        }

        let mut restore = self.restore.lock().unwrap_or_else(|e| e.into_inner());
        let original_seq = unsafe { GetClipboardSequenceNumber() };
        let snapshot = if cfg.keep_on_clipboard {
            None
        } else {
            ClipboardSnapshot::read(&mut self.clipboard).ok()
        };

        wait_for_conflicting_modifiers();

        let mut target = Foreground::read();
        if target.is_shell() && return_to.is_some_and(bring_to_front) {
            target = Foreground::read();
        }

        if unsafe { GetClipboardSequenceNumber() } != original_seq {
            return Err(eyre!("clipboard changed while transcript was being prepared"));
        }

        let is_shell = target.is_shell();
        if cfg.keep_on_clipboard {
            self.clipboard
                .set()
                .text(text.to_string())
                .wrap_err("could not place transcript on clipboard")?;
            restore.keep();
        } else {
            self.clipboard
                .set()
                .exclude_from_history()
                .exclude_from_cloud()
                .text(text.to_string())
                .wrap_err("could not place transcript on clipboard")?;
        }

        if is_shell {
            restore.keep();
            tracing::warn!("paste target is the Windows shell; transcript left on clipboard");
            return Ok(());
        }

        let generation = if cfg.keep_on_clipboard {
            None
        } else {
            let transcript_seq = unsafe { GetClipboardSequenceNumber() };
            Some(restore.register(snapshot, transcript_seq))
        };
        drop(restore);

        let remote_desktop = target
            .application
            .as_deref()
            .is_some_and(|s| REMOTE_DESKTOP_STEMS.contains(&s));
        if remote_desktop {
            thread::sleep(REMOTE_DESKTOP_PASTE_DELAY);
        }

        let use_shift = cfg.terminal_shift
            || target
                .application
                .as_deref()
                .is_some_and(|s| TERMINAL_STEMS.contains(&s));
        tracing::info!(
            application = ?target.application,
            class = %target.class,
            focus_class = ?target.focus_class,
            use_shift,
            "pasting transcript into foreground window"
        );
        if let Err(err) = send_paste_shortcut(use_shift) {
            self.restore.lock().unwrap_or_else(|e| e.into_inner()).keep();
            return Err(err);
        }

        if let Some(generation) = generation {
            let restore_arc = self.restore.clone();
            let delay = if remote_desktop {
                REMOTE_DESKTOP_RESTORE_DELAY
            } else {
                CLIPBOARD_RESTORE_DELAY
            };
            thread::spawn(move || {
                thread::sleep(delay);
                let seq = unsafe { GetClipboardSequenceNumber() };
                let snap = restore_arc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take_if_valid(generation, seq);
                if let Some(snap) = snap
                    && let Ok(mut cb) = arboard::Clipboard::new()
                {
                    let _ = snap.restore(&mut cb);
                }
            });
        }

        Ok(())
    }
}

#[derive(Default)]
struct Foreground {
    window: isize,
    class: String,
    application: Option<String>,
    focus_class: Option<String>,
}

impl Foreground {
    fn read() -> Self {
        unsafe {
            let window = GetForegroundWindow();
            if window.is_null() {
                return Self::default();
            }
            Self {
                window: window as isize,
                class: window_class(window),
                application: window_process_stem(window),
                focus_class: focused_window_class(),
            }
        }
    }

    fn is_shell(&self) -> bool {
        if self.window == 0 {
            return true;
        }
        let is_explorer = self
            .application
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("explorer"));
        let is_shell_cls = SHELL_CLASSES
            .iter()
            .any(|c| self.class.eq_ignore_ascii_case(c));
        let is_edit = self.focus_class.as_deref().is_some_and(|c| {
            c.eq_ignore_ascii_case("edit") || c.to_ascii_lowercase().starts_with("richedit")
        });
        is_explorer && is_shell_cls && !is_edit
    }
}

fn window_process_stem(window: HWND) -> Option<String> {
    if window.is_null() {
        return None;
    }
    unsafe {
        let mut pid = 0_u32;
        GetWindowThreadProcessId(window, &mut pid);
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buffer = [0_u16; 1024];
        let mut length = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        let path = PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize]));
        path.file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
    }
}

fn window_class(window: HWND) -> String {
    let mut buffer = [0_u16; 256];
    let length = unsafe { GetClassNameW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

fn focused_window_class() -> Option<String> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let filled = unsafe { GetGUIThreadInfo(0, &mut info) } != 0;
    (filled && !info.hwndFocus.is_null()).then(|| window_class(info.hwndFocus))
}

fn bring_to_front(capture: CaptureWindow) -> bool {
    let window = capture.window as HWND;
    unsafe {
        if IsWindow(window) == 0 || IsWindowVisible(window) == 0 || IsIconic(window) != 0 {
            return false;
        }
        let mut pid = 0_u32;
        let thread = GetWindowThreadProcessId(window, &mut pid);
        if thread == 0 || pid != capture.pid || pid == GetCurrentProcessId() {
            return false;
        }
        SetForegroundWindow(window);
    }
    let started = Instant::now();
    loop {
        if unsafe { GetForegroundWindow() } == window {
            return true;
        }
        if started.elapsed() >= RETURN_TIMEOUT {
            return false;
        }
        thread::sleep(RETURN_POLL);
    }
}

fn wait_for_conflicting_modifiers() {
    let deadline = Instant::now() + Duration::from_secs(2);
    while [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(key_down)
    {
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn key_down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

fn foreground_scan_code(key: u16) -> u16 {
    unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
        MapVirtualKeyExW(u32::from(key), MAPVK_VK_TO_VSC, GetKeyboardLayout(thread)) as u16
    }
}

fn send_paste_shortcut(shift: bool) -> Result<()> {
    let ctrl_held = key_down(VK_CONTROL);
    let input = |key: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: foreground_scan_code(key),
                dwFlags: flags,
                time: 0,
                dwExtraInfo: HEX_INJECTED,
            },
        },
    };
    let mut inputs = Vec::with_capacity(6);
    if !ctrl_held {
        inputs.push(input(VK_CONTROL, 0));
    }
    if shift {
        inputs.push(input(VK_SHIFT, 0));
    }
    inputs.push(input(VK_V, 0));
    inputs.push(input(VK_V, KEYEVENTF_KEYUP));
    if shift {
        inputs.push(input(VK_SHIFT, KEYEVENTF_KEYUP));
    }
    if !ctrl_held {
        inputs.push(input(VK_CONTROL, KEYEVENTF_KEYUP));
    }
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent != inputs.len() as u32 {
        return Err(eyre!("Windows rejected synthetic paste input"));
    }
    Ok(())
}
