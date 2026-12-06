//! Low-level Windows keyboard hook for the Alt dictation key.
//! Handles Left/Right/Both Alt, chord rejection (Alt+Tab, Alt+F4, etc.),
//! AltGr filtering (LCtrl + RAlt), Hold / Toggle / HoldOrDoubleTap modes,
//! and automatic hook re-arming when foreground apps or timeouts silence hooks.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use color_eyre::eyre::{Result, eyre};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, LASTINPUTINFO, SendInput, VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LMENU,
    VK_LWIN, VK_MENU, VK_RMENU, VK_RWIN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetMessageW, HC_ACTION, HHOOK,
    KBDLLHOOKSTRUCT, KillTimer, LLKHF_INJECTED, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};

use crate::config::{AltSide, HotkeyMode};

pub const HEX_INJECTED: usize = 0x4845_5831; // "HEX1"

const DOUBLE_TAP_WINDOW_MS: u32 = 340;
const TAP_MAX_MS: u32 = 280;
const CHORD_GRACE_MS: u32 = 45;
const WATCHDOG_TIMER_MS: u32 = 250;
const REARM_DELAY_MS: u32 = 1_500;
const SESSION_INPUT_MS: u32 = 1_000;
const HOOK_SILENCE_MS: u32 = 2_500;
const HOOK_SILENCE_MAX_MS: u32 = 60_000;

static KEYBOARD_HOOK: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static FOLLOWUP_TIMER: AtomicUsize = AtomicUsize::new(0);
static LAST_HOOK_EVENT_MS: AtomicU32 = AtomicU32::new(0);
static KEY_GENERATION: AtomicU32 = AtomicU32::new(0);
static FIRST_KEY_LOGGED: AtomicBool = AtomicBool::new(false);
static REARM_FAILED_LOGGED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HotkeyEvent {
    /// Alt pressed; recording & provisional thock sound should start.
    Start,
    /// Alt released or toggled off; finish recording and transcribe.
    Stop,
    /// Escape pressed or chord detected (e.g. Alt+Tab); cancel recording.
    Cancel,
}

pub struct HotkeyMonitor {
    events: Receiver<HotkeyEvent>,
    thread_id: u32,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl HotkeyMonitor {
    pub fn start(side: AltSide, mode: HotkeyMode) -> Result<Self> {
        let (tx, events) = mpsc::sync_channel(64);
        let (id_tx, id_rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();

        let worker = thread::Builder::new()
            .name("hex-hotkey".into())
            .spawn(move || {
                let tid = unsafe { GetCurrentThreadId() };
                let mut msg = MSG::default();
                // Create the message queue before installing hooks, timers, or returning `tid`.
                unsafe {
                    PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_NOREMOVE);
                }

                let now = unsafe { GetTickCount() };
                LAST_HOOK_EVENT_MS.store(now, Ordering::Relaxed);
                KEY_GENERATION.store(0, Ordering::Relaxed);
                FIRST_KEY_LOGGED.store(false, Ordering::Relaxed);
                REARM_FAILED_LOGGED.store(false, Ordering::Relaxed);

                install_hook_state(tx, side, mode);
                let hook = install_keyboard_hook();
                if hook.is_null() {
                    let err = std::io::Error::last_os_error();
                    let _ = id_tx.send(Err(eyre!(
                        "SetWindowsHookExW(WH_KEYBOARD_LL) failed: {err}"
                    )));
                    clear_hook_state();
                    return;
                }
                KEYBOARD_HOOK.store(hook, Ordering::SeqCst);

                let foreground_hook = unsafe {
                    SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
                        ptr::null_mut(),
                        Some(foreground_changed),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                };
                if foreground_hook.is_null() {
                    tracing::warn!("could not watch foreground window for keyboard hook re-arming");
                }

                let watchdog_timer =
                    unsafe { SetTimer(ptr::null_mut(), 0, WATCHDOG_TIMER_MS, None) };
                let mut silence = SilenceWatch::new();
                let _ = id_tx.send(Ok(tid));

                while !worker_stop.load(Ordering::Acquire) {
                    let status = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
                    if status <= 0 {
                        break;
                    }
                    if msg.message == WM_TIMER {
                        let followup = FOLLOWUP_TIMER.load(Ordering::SeqCst);
                        if followup != 0 && msg.wParam == followup {
                            FOLLOWUP_TIMER.store(0, Ordering::SeqCst);
                            unsafe {
                                KillTimer(ptr::null_mut(), followup);
                            }
                            let _ = swap_keyboard_hook(false);
                            continue;
                        }
                        if watchdog_timer != 0 && msg.wParam == watchdog_timer {
                            with_state(|st| st.watchdog_tick());
                            silence.poll();
                            continue;
                        }
                    }
                    unsafe {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                if watchdog_timer != 0 {
                    unsafe { KillTimer(ptr::null_mut(), watchdog_timer) };
                }
                let followup = FOLLOWUP_TIMER.swap(0, Ordering::SeqCst);
                if followup != 0 {
                    unsafe { KillTimer(ptr::null_mut(), followup) };
                }
                if !foreground_hook.is_null() {
                    unsafe { UnhookWinEvent(foreground_hook) };
                }
                let active_hook = KEYBOARD_HOOK.swap(ptr::null_mut(), Ordering::SeqCst);
                if !active_hook.is_null() {
                    unsafe { UnhookWindowsHookEx(active_hook) };
                }
                clear_hook_state();
            })?;

        let thread_id = id_rx
            .recv()
            .map_err(|_| eyre!("hotkey thread exited before installing hook"))??;

        Ok(Self {
            events,
            thread_id,
            stop,
            worker: Some(worker),
        })
    }

    pub fn receiver(&self) -> &Receiver<HotkeyEvent> {
        &self.events
    }
}

impl Drop for HotkeyMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn install_keyboard_hook() -> HHOOK {
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), ptr::null_mut(), 0) }
}

fn swap_keyboard_hook(schedule_followup: bool) -> bool {
    let previous = KEYBOARD_HOOK.load(Ordering::SeqCst);
    let fresh = install_keyboard_hook();
    if fresh.is_null() {
        let error = std::io::Error::last_os_error();
        if !REARM_FAILED_LOGGED.swap(true, Ordering::Relaxed) {
            tracing::warn!(%error, "failed to re-arm Windows keyboard hook");
        }
        return false;
    }
    KEYBOARD_HOOK.store(fresh, Ordering::SeqCst);
    REARM_FAILED_LOGGED.store(false, Ordering::Relaxed);
    if !previous.is_null() {
        unsafe { UnhookWindowsHookEx(previous) };
    }
    if schedule_followup {
        let stale = FOLLOWUP_TIMER.swap(0, Ordering::SeqCst);
        if stale != 0 {
            unsafe { KillTimer(ptr::null_mut(), stale) };
        }
        let timer = unsafe { SetTimer(ptr::null_mut(), 0, REARM_DELAY_MS, None) };
        FOLLOWUP_TIMER.store(timer, Ordering::SeqCst);
    }
    true
}

unsafe extern "system" fn foreground_changed(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let _ = swap_keyboard_hook(true);
}

struct SilenceWatch {
    seen_generation: u32,
    last_rearm_ms: u32,
    wait_ms: u32,
    streak: u32,
}

impl SilenceWatch {
    fn new() -> Self {
        Self {
            seen_generation: 0,
            last_rearm_ms: 0,
            wait_ms: HOOK_SILENCE_MS,
            streak: 0,
        }
    }

    fn poll(&mut self) {
        let generation = KEY_GENERATION.load(Ordering::Relaxed);
        if generation != self.seen_generation {
            self.seen_generation = generation;
            self.last_rearm_ms = 0;
            self.wait_ms = HOOK_SILENCE_MS;
            self.streak = 0;
            if !FIRST_KEY_LOGGED.swap(true, Ordering::Relaxed) {
                tracing::info!("Windows keyboard hook receiving keys");
            }
            return;
        }

        let Some(session_last_ms) = session_last_input_ms() else {
            return;
        };
        let now = unsafe { GetTickCount() };
        if now.saturating_sub(session_last_ms) > SESSION_INPUT_MS {
            return;
        }
        let hook_last_ms = LAST_HOOK_EVENT_MS.load(Ordering::Relaxed);
        let since_hook = now.saturating_sub(hook_last_ms);
        let since_rearm = if self.last_rearm_ms == 0 {
            since_hook
        } else {
            now.saturating_sub(self.last_rearm_ms)
        };
        if since_hook < HOOK_SILENCE_MS || since_rearm < self.wait_ms {
            return;
        }

        self.last_rearm_ms = now;
        self.wait_ms = self.wait_ms.saturating_mul(2).min(HOOK_SILENCE_MAX_MS);
        self.streak = self.streak.saturating_add(1);
        if swap_keyboard_hook(false) {
            tracing::info!(
                streak = self.streak,
                silence_ms = since_hook,
                "re-armed Windows keyboard hook after input silence"
            );
        }
    }
}

fn session_last_input_ms() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let ok = unsafe { GetLastInputInfo(&mut info) };
    (ok != 0).then_some(info.dwTime)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CaptureState {
    Idle,
    /// Held while recording (may become a tap if released quickly).
    Held { pressed_at: u32 },
    /// Waiting after first quick tap to see if a second tap locks hands-free.
    FirstTapReleased { released_at: u32 },
    /// Hands-free locked (from double-tap or Toggle mode); next Alt press stops.
    Locked,
}

struct HookState {
    tx: SyncSender<HotkeyEvent>,
    side: AltSide,
    mode: HotkeyMode,
    left_alt_down: bool,
    right_alt_down: bool,
    left_ctrl_down: bool,
    left_ctrl_down_at: u32,
    state: CaptureState,
    /// Ignore key-up after a chord or cancel until Alt is physically released.
    suppressed_until_release: bool,
}

impl HookState {
    fn matches_alt_vk(&self, vk: u16) -> bool {
        match self.side {
            AltSide::Left => vk == VK_LMENU,
            AltSide::Right => vk == VK_RMENU,
            AltSide::Both => vk == VK_LMENU || vk == VK_RMENU,
        }
    }

    fn target_alt_down(&self) -> bool {
        match self.side {
            AltSide::Left => self.left_alt_down,
            AltSide::Right => self.right_alt_down,
            AltSide::Both => self.left_alt_down || self.right_alt_down,
        }
    }

    fn emit(&self, event: HotkeyEvent) {
        let _ = self.tx.try_send(event);
    }

    fn on_key(&mut self, vk: u16, is_down: bool, time: u32) {
        // Track Left Ctrl for AltGr detection (Windows sends LCtrl + RAlt together).
        if vk == VK_LCONTROL {
            self.left_ctrl_down = is_down;
            if is_down {
                self.left_ctrl_down_at = time;
            }
            // If user holds Left Alt then presses LCtrl -> chord.
            if is_down && matches!(self.state, CaptureState::Held { .. }) {
                self.abort_chord();
            }
            return;
        }

        if vk == VK_LMENU || vk == VK_RMENU {
            let was_target_down = self.target_alt_down();
            if vk == VK_LMENU {
                self.left_alt_down = is_down;
            } else {
                self.right_alt_down = is_down;
            }
            if !self.matches_alt_vk(vk) {
                return;
            }
            // AltGr check: Right Alt paired with a just-pressed Left Ctrl.
            if vk == VK_RMENU
                && is_down
                && self.left_ctrl_down
                && time.saturating_sub(self.left_ctrl_down_at) <= 25
            {
                return;
            }
            // Windows enters keyboard "menu mode" (SC_KEYMENU) whenever Alt alone is
            // pressed and released with no other key in between — this is what makes
            // the foreground app (editors, terminals, Claude Code) act as if a Tab or
            // menu-navigation key fired right as dictation starts, and later steals the
            // paste keystroke. A single inert, injected Ctrl tap right as the real Alt
            // goes down is enough to break that "lone Alt" sequence for Windows, without
            // holding any modifier down for the whole recording (which would otherwise
            // change the meaning of scroll/click while dictating). It never reaches our
            // own hotkey logic (tagged HEX_INJECTED, filtered in `hook_proc`).
            if !was_target_down && is_down {
                inject_alt_menu_guard_tap();
            }
            if is_down {
                self.on_alt_down(time);
            } else if !self.target_alt_down() {
                self.on_alt_up(time);
            }
            return;
        }

        // Escape cancels an active recording (especially when locked/toggled).
        if vk == VK_ESCAPE && is_down && self.state != CaptureState::Idle {
            self.state = CaptureState::Idle;
            self.suppressed_until_release = self.target_alt_down();
            self.emit(HotkeyEvent::Cancel);
            return;
        }

        // Any other key pressed while Alt is held down turns the press into a chord (e.g. Alt+Tab).
        if is_down && matches!(self.state, CaptureState::Held { .. }) {
            self.abort_chord();
        }
    }

    fn abort_chord(&mut self) {
        self.state = CaptureState::Idle;
        self.suppressed_until_release = true;
        self.emit(HotkeyEvent::Cancel);
    }

    fn on_alt_down(&mut self, time: u32) {
        if self.suppressed_until_release {
            return;
        }
        // Ignore auto-repeat while already holding Alt.
        if matches!(self.state, CaptureState::Held { .. }) {
            return;
        }
        match self.mode {
            HotkeyMode::Hold => {
                if self.state == CaptureState::Idle {
                    self.state = CaptureState::Held { pressed_at: time };
                    self.emit(HotkeyEvent::Start);
                }
            }
            HotkeyMode::Toggle => {
                if self.state == CaptureState::Idle {
                    self.state = CaptureState::Locked;
                    self.suppressed_until_release = true;
                    self.emit(HotkeyEvent::Start);
                } else if self.state == CaptureState::Locked {
                    self.state = CaptureState::Idle;
                    self.suppressed_until_release = true;
                    self.emit(HotkeyEvent::Stop);
                }
            }
            HotkeyMode::HoldOrDoubleTap => match self.state {
                CaptureState::Idle => {
                    self.state = CaptureState::Held { pressed_at: time };
                    self.emit(HotkeyEvent::Start);
                }
                CaptureState::FirstTapReleased { released_at } => {
                    if time.saturating_sub(released_at) <= DOUBLE_TAP_WINDOW_MS {
                        // Second tap locks hands-free mode!
                        self.state = CaptureState::Locked;
                        self.suppressed_until_release = true;
                        self.emit(HotkeyEvent::Start);
                    } else {
                        self.state = CaptureState::Held { pressed_at: time };
                        self.emit(HotkeyEvent::Start);
                    }
                }
                CaptureState::Locked => {
                    // Pressing Alt while locked stops hands-free recording.
                    self.state = CaptureState::Idle;
                    self.suppressed_until_release = true;
                    self.emit(HotkeyEvent::Stop);
                }
                CaptureState::Held { .. } => {}
            },
        }
    }

    fn on_alt_up(&mut self, time: u32) {
        if self.suppressed_until_release {
            self.suppressed_until_release = false;
            return;
        }
        if let CaptureState::Held { pressed_at } = self.state {
            let held_ms = time.saturating_sub(pressed_at);
            if held_ms <= CHORD_GRACE_MS {
                // Very brief tap: if HoldOrDoubleTap, allow second tap to lock; otherwise cancel.
                if self.mode == HotkeyMode::HoldOrDoubleTap {
                    self.state = CaptureState::FirstTapReleased { released_at: time };
                } else {
                    self.state = CaptureState::Idle;
                }
                self.emit(HotkeyEvent::Cancel);
            } else if self.mode == HotkeyMode::HoldOrDoubleTap && held_ms <= TAP_MAX_MS {
                self.state = CaptureState::FirstTapReleased { released_at: time };
                self.emit(HotkeyEvent::Stop);
            } else {
                self.state = CaptureState::Idle;
                self.emit(HotkeyEvent::Stop);
            }
        }
    }

    fn watchdog_tick(&mut self) {
        let now = unsafe { GetTickCount() };
        if let CaptureState::FirstTapReleased { released_at } = self.state
            && now.saturating_sub(released_at) > DOUBLE_TAP_WINDOW_MS
        {
            self.state = CaptureState::Idle;
        }
        // Recover if Alt key-up was lost (e.g. UAC / Win+L).
        let phys_left = unsafe { GetAsyncKeyState(i32::from(VK_LMENU)) } < 0;
        let phys_right = unsafe { GetAsyncKeyState(i32::from(VK_RMENU)) } < 0;
        if self.left_alt_down && !phys_left {
            self.left_alt_down = false;
            if !self.target_alt_down() {
                self.on_alt_up(now);
            }
        }
        if self.right_alt_down && !phys_right {
            self.right_alt_down = false;
            if !self.target_alt_down() {
                self.on_alt_up(now);
            }
        }
        let _ = (VK_MENU, VK_LWIN, VK_RWIN);
    }
}

/// Sends a synthetic, HEX_INJECTED-tagged Ctrl key edge paired with each real Alt
/// edge. See the call site in `on_key` for why this exists.
/// Sends a single, inert, HEX_INJECTED-tagged Ctrl tap (down then up) right as
/// the real Alt edge begins. See the call site in `on_key` for why this exists.
fn inject_alt_menu_guard_tap() {
    let input = |flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_CONTROL,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: HEX_INJECTED,
            },
        },
    };
    let inputs = [input(0), input(KEYEVENTF_KEYUP)];
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32);
    }
}

static HOOK_STATE: OnceLock<std::sync::Mutex<Option<HookState>>> = OnceLock::new();

fn state_lock() -> &'static std::sync::Mutex<Option<HookState>> {
    HOOK_STATE.get_or_init(|| std::sync::Mutex::new(None))
}

fn install_hook_state(tx: SyncSender<HotkeyEvent>, side: AltSide, mode: HotkeyMode) {
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(HookState {
        tx,
        side,
        mode,
        left_alt_down: false,
        right_alt_down: false,
        left_ctrl_down: false,
        left_ctrl_down_at: 0,
        state: CaptureState::Idle,
        suppressed_until_release: false,
    });
}

fn clear_hook_state() {
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

fn with_state(f: impl FnOnce(&mut HookState)) {
    if let Ok(mut guard) = state_lock().try_lock()
        && let Some(st) = guard.as_mut()
    {
        f(st);
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let now = unsafe { GetTickCount() };
    LAST_HOOK_EVENT_MS.store(now, Ordering::Relaxed);
    KEY_GENERATION.fetch_add(1, Ordering::Relaxed);

    if code == HC_ACTION as i32 && lparam != 0 {
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if info.dwExtraInfo != HEX_INJECTED {
            let msg = wparam as u32;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if is_down || is_up {
                let vk = info.vkCode as u16;
                let time = if (info.flags & LLKHF_INJECTED) != 0 {
                    now
                } else {
                    info.time
                };
                with_state(|st| st.on_key(vk, is_down, time));
            }
        }
    }
    unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
}
