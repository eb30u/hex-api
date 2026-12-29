//! Low-level Windows keyboard hook for the dictation hotkey (`Ctrl + Win` or `Alt`).
//! Handles modifier chords, chord rejection (`Ctrl+Win+D`, `Alt+Tab`, etc.),
//! Windows Start-menu release masking (`MASK_KEY`), AltGr filtering (`LCtrl + RAlt`),
//! Hold / Toggle / HoldOrDoubleTap modes, and automatic hook re-arming when
//! foreground apps or timeouts silence hooks.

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
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, LASTINPUTINFO, SendInput, VK_CONTROL, VK_ESCAPE,
    VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
    VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetMessageW, HC_ACTION, HHOOK,
    KBDLLHOOKSTRUCT, KillTimer, LLKHF_EXTENDED, LLKHF_INJECTED, MSG, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};

use crate::config::{AltSide, HotkeyConfig, HotkeyMode, HotkeyTrigger};

pub const HEX_INJECTED: usize = 0x4845_5831; // "HEX1"

/// Unassigned virtual key injected before a suppressed `Win` release so Windows
/// sees a chord instead of a lone `Win` tap and keeps the Start menu closed.
const MASK_KEY: u16 = 0xE8;

const DOUBLE_TAP_WINDOW_MS: u32 = 340;
const TAP_MAX_MS: u32 = 280;
const CHORD_GRACE_MS: u32 = 45;
const WATCHDOG_TIMER_MS: u32 = 250;
const REARM_DELAY_MS: u32 = 1_500;
const SESSION_INPUT_MS: u32 = 1_000;
const HOOK_SILENCE_MS: u32 = 2_500;
const HOOK_SILENCE_MAX_MS: u32 = 60_000;

static WHEEL_HOOK: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static KEYBOARD_HOOK: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static FOLLOWUP_TIMER: AtomicUsize = AtomicUsize::new(0);
static LAST_HOOK_EVENT_MS: AtomicU32 = AtomicU32::new(0);
static KEY_GENERATION: AtomicU32 = AtomicU32::new(0);
static FIRST_KEY_LOGGED: AtomicBool = AtomicBool::new(false);
static REARM_FAILED_LOGGED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HotkeyEvent {
    Select(crate::picker::Engine),
    Translate,
    Recover,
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
    pub fn start(config: &HotkeyConfig) -> Result<Self> {
        let hotkey = config.clone();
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

                install_hook_state(tx, &hotkey);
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
                set_wheel_hook(false);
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
    Held {
        pressed_at: u32,
    },
    /// Waiting after first quick tap to see if a second tap locks hands-free.
    FirstTapReleased {
        released_at: u32,
    },
    /// Hands-free locked (from double-tap or Toggle mode); next trigger press stops.
    Locked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HookAction {
    Consume,
    GuardAlt,
    Pass,
    /// Suppress a `Win` key-up and replay `[MASK_KEY down/up, win up]` so Start stays closed.
    MaskRelease,
}

struct HookState {
    picker: bool,
    consumed: [bool; 4],
    command: Option<HotkeyEvent>,
    tx: SyncSender<HotkeyEvent>,
    trigger: HotkeyTrigger,
    side: AltSide,
    mode: HotkeyMode,
    left_alt_down: bool,
    right_alt_down: bool,
    left_ctrl_down: bool,
    right_ctrl_down: bool,
    left_win_down: bool,
    right_win_down: bool,
    left_shift_down: bool,
    right_shift_down: bool,
    left_ctrl_down_at: u32,
    state: CaptureState,
    /// Ignore presses/releases after a lock, toggle, chord, or cancel until trigger keys release.
    suppressed_until_release: bool,
    /// Mask the next `Win` key-up when a `Ctrl+Win` shortcut triggered a dictation action.
    mask_win_release: bool,
}

impl HookState {
    fn new(tx: SyncSender<HotkeyEvent>, config: &HotkeyConfig) -> Self {
        Self {
            tx,
            picker: config.picker,
            consumed: [false; 4],
            command: None,
            trigger: config.trigger,
            side: config.alt,
            mode: config.mode,
            left_alt_down: false,
            right_alt_down: false,
            left_ctrl_down: false,
            right_ctrl_down: false,
            left_win_down: false,
            right_win_down: false,
            left_shift_down: false,
            right_shift_down: false,
            left_ctrl_down_at: 0,
            state: CaptureState::Idle,
            suppressed_until_release: false,
            mask_win_release: false,
        }
    }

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

    fn ctrl_down(&self) -> bool {
        self.left_ctrl_down || self.right_ctrl_down
    }

    fn win_down(&self) -> bool {
        self.left_win_down || self.right_win_down
    }

    fn alt_down(&self) -> bool {
        self.left_alt_down || self.right_alt_down
    }

    fn shift_down(&self) -> bool {
        self.left_shift_down || self.right_shift_down
    }

    fn is_trigger_vk(&self, vk: u16) -> bool {
        match self.trigger {
            HotkeyTrigger::Alt => self.matches_alt_vk(vk),
            HotkeyTrigger::CtrlWin => {
                matches!(vk, VK_LCONTROL | VK_RCONTROL | VK_LWIN | VK_RWIN)
            }
        }
    }

    fn trigger_complete(&self) -> bool {
        match self.trigger {
            HotkeyTrigger::Alt => self.target_alt_down(),
            HotkeyTrigger::CtrlWin => self.ctrl_down() && self.win_down(),
        }
    }

    fn trigger_any_down(&self) -> bool {
        match self.trigger {
            HotkeyTrigger::Alt => self.target_alt_down(),
            HotkeyTrigger::CtrlWin => self.ctrl_down() || self.win_down(),
        }
    }

    fn extra_modifier_down(&self) -> bool {
        match self.trigger {
            HotkeyTrigger::Alt => false,
            HotkeyTrigger::CtrlWin => self.alt_down() || self.shift_down(),
        }
    }

    fn update_modifier(&mut self, vk: u16, is_down: bool, time: u32) {
        match vk {
            VK_LCONTROL => {
                self.left_ctrl_down = is_down;
                if is_down {
                    self.left_ctrl_down_at = time;
                }
            }
            VK_RCONTROL => self.right_ctrl_down = is_down,
            VK_LWIN => self.left_win_down = is_down,
            VK_RWIN => self.right_win_down = is_down,
            VK_LMENU => self.left_alt_down = is_down,
            VK_RMENU => self.right_alt_down = is_down,
            VK_LSHIFT => self.left_shift_down = is_down,
            VK_RSHIFT => self.right_shift_down = is_down,
            _ => {}
        }
    }

    fn translation_chord(&self) -> bool {
        matches!(self.command, Some(HotkeyEvent::Translate))
            && matches!(self.state, CaptureState::Held { .. })
            && self.trigger_complete()
            && self.shift_down()
            && !self.alt_down()
    }

    fn emit(&self, event: HotkeyEvent) {
        let _ = self.tx.try_send(event);
    }

    fn on_key(&mut self, vk: u16, is_down: bool, time: u32) -> HookAction {
        let was_alt_down = self.target_alt_down();
        self.update_modifier(vk, is_down, time);

        let picker_chord = self.picker && self.trigger == HotkeyTrigger::CtrlWin;
        // A command added to the second tap is a hold, not a hands-free lock.
        if picker_chord
            && is_down
            && self.trigger_complete()
            && !self.alt_down()
            && self.state == CaptureState::Locked
            && self.suppressed_until_release
            && matches!(vk, VK_LSHIFT | VK_RSHIFT | 0x5A)
        {
            self.state = CaptureState::Held { pressed_at: time };
            self.suppressed_until_release = false;
        }
        if picker_chord
            && is_down
            && !self.alt_down()
            && self.trigger_complete()
            && self.shift_down()
            && (self.is_trigger_vk(vk) || matches!(vk, VK_LSHIFT | VK_RSHIFT))
        {
            if !self.suppressed_until_release && self.state != CaptureState::Locked {
                if !matches!(self.state, CaptureState::Held { .. }) {
                    self.state = CaptureState::Held { pressed_at: time };
                    self.mask_win_release = true;
                    self.emit(HotkeyEvent::Start);
                }
                if self.command.is_none() {
                    self.command = Some(HotkeyEvent::Translate);
                    self.emit(HotkeyEvent::Translate);
                }
            }
            // Let Windows see both Shift transitions, including Shift pressed first.
            return HookAction::Pass;
        }

        if self.is_trigger_vk(vk) {
            // AltGr check: Right Alt paired with a just-pressed Left Ctrl.
            if self.trigger == HotkeyTrigger::Alt
                && vk == VK_RMENU
                && is_down
                && self.left_ctrl_down
                && time.saturating_sub(self.left_ctrl_down_at) <= 25
            {
                return HookAction::Pass;
            }
            if is_down {
                if self.trigger_complete() && !self.extra_modifier_down() {
                    self.on_trigger_down(time);
                    if self.trigger == HotkeyTrigger::Alt && !was_alt_down {
                        return HookAction::GuardAlt;
                    }
                }
                return HookAction::Pass;
            }

            let should_mask = self.trigger == HotkeyTrigger::CtrlWin
                && matches!(vk, VK_LWIN | VK_RWIN)
                && self.mask_win_release
                && !self.win_down();
            if should_mask {
                self.mask_win_release = false;
            }
            if !self.trigger_complete() {
                self.on_trigger_up(time);
            }
            if !self.trigger_any_down() {
                self.suppressed_until_release = false;
            }
            return if should_mask {
                HookAction::MaskRelease
            } else {
                HookAction::Pass
            };
        }

        // Keep key repeat and the matching key-up out of the foreground application.
        if picker_chord && matches!(vk, 0x31..=0x33 | 0x5A) {
            let i = if vk == 0x5A { 3 } else { (vk - 0x31) as usize };
            if self.consumed[i] {
                self.consumed[i] = is_down;
                return HookAction::Consume;
            }
            if is_down
                && self.trigger_complete()
                && !self.extra_modifier_down()
                && matches!(self.state, CaptureState::Held { .. })
            {
                self.consumed[i] = true;
                if i == 3 {
                    if self.command.is_none() {
                        self.command = Some(HotkeyEvent::Recover);
                        self.emit(HotkeyEvent::Recover);
                    }
                } else {
                    self.emit(HotkeyEvent::Select(crate::picker::Engine::ALL[i]));
                }
                return HookAction::Consume;
            }
        }

        // Escape cancels an active recording (especially when locked/toggled).
        if vk == VK_ESCAPE && is_down && self.state != CaptureState::Idle {
            self.command = None;
            self.state = CaptureState::Idle;
            self.suppressed_until_release = self.trigger_any_down();
            self.mask_win_release = false;
            self.emit(HotkeyEvent::Cancel);
            return HookAction::Pass;
        }

        // Any other key (or unconfigured modifier) while holding turns it into another app's chord.
        if is_down && matches!(self.state, CaptureState::Held { .. }) {
            self.abort_chord();
        }
        HookAction::Pass
    }

    fn abort_chord(&mut self) {
        self.command = None;
        self.state = CaptureState::Idle;
        self.suppressed_until_release = true;
        self.mask_win_release = false;
        self.emit(HotkeyEvent::Cancel);
    }

    fn on_trigger_down(&mut self, time: u32) {
        if self.suppressed_until_release {
            return;
        }
        // Ignore auto-repeat while already holding the trigger.
        if matches!(self.state, CaptureState::Held { .. }) {
            return;
        }
        let emitted = match self.mode {
            HotkeyMode::Hold => {
                if self.state == CaptureState::Idle {
                    self.state = CaptureState::Held { pressed_at: time };
                    self.emit(HotkeyEvent::Start);
                    true
                } else {
                    false
                }
            }
            HotkeyMode::Toggle => {
                if self.state == CaptureState::Idle {
                    self.state = CaptureState::Locked;
                    self.suppressed_until_release = true;
                    self.emit(HotkeyEvent::Start);
                    true
                } else if self.state == CaptureState::Locked {
                    self.state = CaptureState::Idle;
                    self.suppressed_until_release = true;
                    self.emit(HotkeyEvent::Stop);
                    true
                } else {
                    false
                }
            }
            HotkeyMode::HoldOrDoubleTap => match self.state {
                CaptureState::Idle => {
                    self.state = CaptureState::Held { pressed_at: time };
                    self.emit(HotkeyEvent::Start);
                    true
                }
                CaptureState::FirstTapReleased { released_at } => {
                    if time.saturating_sub(released_at) <= DOUBLE_TAP_WINDOW_MS {
                        // Second tap locks hands-free mode.
                        self.state = CaptureState::Locked;
                        self.suppressed_until_release = true;
                        self.emit(HotkeyEvent::Start);
                    } else {
                        self.state = CaptureState::Held { pressed_at: time };
                        self.emit(HotkeyEvent::Start);
                    }
                    true
                }
                CaptureState::Locked => {
                    // Pressing the trigger while locked stops hands-free recording.
                    self.state = CaptureState::Idle;
                    self.suppressed_until_release = true;
                    self.emit(HotkeyEvent::Stop);
                    true
                }
                CaptureState::Held { .. } => false,
            },
        };
        if emitted && self.trigger == HotkeyTrigger::CtrlWin {
            self.mask_win_release = true;
        }
    }

    fn on_trigger_up(&mut self, time: u32) {
        if self.suppressed_until_release {
            return;
        }
        if let CaptureState::Held { pressed_at } = self.state {
            if self.command.take().is_some() {
                self.state = CaptureState::Idle;
                self.suppressed_until_release = self.trigger_any_down();
                self.emit(HotkeyEvent::Stop);
                return;
            }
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
        // Recover if any modifier key-up was lost (e.g. UAC / Win+L).
        let checks = [
            (VK_LMENU, self.left_alt_down),
            (VK_RMENU, self.right_alt_down),
            (VK_LCONTROL, self.left_ctrl_down),
            (VK_RCONTROL, self.right_ctrl_down),
            (VK_LWIN, self.left_win_down),
            (VK_RWIN, self.right_win_down),
            (VK_LSHIFT, self.left_shift_down),
            (VK_RSHIFT, self.right_shift_down),
        ];
        let mut released_trigger = false;
        for (vk, was_down) in checks {
            if was_down && unsafe { GetAsyncKeyState(i32::from(vk)) } >= 0 {
                self.update_modifier(vk, false, now);
                if self.is_trigger_vk(vk) {
                    released_trigger = true;
                }
            }
        }
        if released_trigger && !self.trigger_complete() {
            self.on_trigger_up(now);
        }
        if !self.trigger_any_down() {
            self.suppressed_until_release = false;
            self.mask_win_release = false;
        }
        let _ = (VK_MENU, VK_SHIFT);
    }
}

static HOOK_STATE: OnceLock<std::sync::Mutex<Option<HookState>>> = OnceLock::new();

fn state_lock() -> &'static std::sync::Mutex<Option<HookState>> {
    HOOK_STATE.get_or_init(|| std::sync::Mutex::new(None))
}

fn install_hook_state(tx: SyncSender<HotkeyEvent>, config: &HotkeyConfig) {
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(HookState::new(tx, config));
}

fn clear_hook_state() {
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

fn with_state<R>(f: impl FnOnce(&mut HookState) -> R) -> Option<R> {
    if let Ok(mut guard) = state_lock().try_lock()
        && let Some(st) = guard.as_mut()
    {
        return Some(f(st));
    }
    None
}

// Installed and removed on the keyboard hook thread, only for a held translation chord.
fn set_wheel_hook(active: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::WH_MOUSE_LL;
    let old = WHEEL_HOOK.load(Ordering::Relaxed);
    if active && old.is_null() {
        let h = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(wheel_proc), ptr::null_mut(), 0) };
        WHEEL_HOOK.store(h, Ordering::Relaxed);
    } else if !active && !old.is_null() {
        unsafe { UnhookWindowsHookEx(old) };
        WHEEL_HOOK.store(ptr::null_mut(), Ordering::Relaxed);
    }
}

fn wheel_params(data: u32, x: i32, y: i32, buttons: u16) -> (WPARAM, LPARAM) {
    let wp = (data & 0xffff0000) | u32::from(buttons & 0x73);
    let lp = (x as u16 as u32) | ((y as u16 as u32) << 16);
    (wp as WPARAM, lp as LPARAM)
}

unsafe extern "system" fn wheel_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_XBUTTON1, VK_XBUTTON2,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        LLMHF_INJECTED, MSLLHOOKSTRUCT, PostMessageW, WM_MOUSEWHEEL, WindowFromPoint,
    };
    if code == HC_ACTION as i32 && w as u32 == WM_MOUSEWHEEL && l != 0 {
        let event = unsafe { &*(l as *const MSLLHOOKSTRUCT) };
        if event.flags & LLMHF_INJECTED == 0
            && with_state(|st| st.translation_chord()) == Some(true)
        {
            let target = unsafe { WindowFromPoint(event.pt) };
            if !target.is_null() {
                let mut buttons = 0;
                for (key, mask) in [
                    (VK_LBUTTON, 1),
                    (VK_RBUTTON, 2),
                    (VK_MBUTTON, 16),
                    (VK_XBUTTON1, 32),
                    (VK_XBUTTON2, 64),
                ] {
                    if unsafe { GetAsyncKeyState(key.into()) } < 0 {
                        buttons |= mask;
                    }
                }
                let (wp, lp) = wheel_params(event.mouseData, event.pt.x, event.pt.y, buttons);
                if unsafe { PostMessageW(target, WM_MOUSEWHEEL, wp, lp) } != 0 {
                    return 1;
                }
            }
        }
    }
    unsafe { CallNextHookEx(ptr::null_mut(), code, w, l) }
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
                let result = with_state(|st| {
                    let action = st.on_key(vk, is_down, time);
                    (action, st.translation_chord())
                });
                if let Some((_, active)) = &result {
                    set_wheel_hook(*active);
                }
                match result.map(|(action, _)| action) {
                    Some(HookAction::MaskRelease) if replay_masked_release(info) => return 1,
                    Some(HookAction::Consume) => return 1,
                    Some(HookAction::GuardAlt) => inject_alt_menu_guard_tap(),
                    _ => {}
                }
            }
        }
    }
    unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
}

/// Prevent a lone Alt from entering menu mode after releasing the hook state lock.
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
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        );
    }
}

/// Taps an unassigned mask key before replaying a `Win` key-up so Windows sees
/// a chord instead of a lone `Win` tap and keeps the Start menu closed.
fn replay_masked_release(release: &KBDLLHOOKSTRUCT) -> bool {
    let extended = if (release.flags & LLKHF_EXTENDED) != 0 {
        KEYEVENTF_EXTENDEDKEY
    } else {
        0
    };
    let input = |vk: u16, scan: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: HEX_INJECTED,
            },
        },
    };
    let inputs = [
        input(MASK_KEY, 0, 0),
        input(MASK_KEY, 0, KEYEVENTF_KEYUP),
        input(
            release.vkCode as u16,
            release.scanCode as u16,
            KEYEVENTF_KEYUP | extended,
        ),
    ];
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    sent as usize == inputs.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl_win_state(mode: HotkeyMode) -> (HookState, Receiver<HotkeyEvent>) {
        let (tx, rx) = mpsc::sync_channel(16);
        let cfg = HotkeyConfig {
            trigger: HotkeyTrigger::CtrlWin,
            picker: false,
            alt: AltSide::Left,
            mode,
        };
        (HookState::new(tx, &cfg), rx)
    }

    fn drain(rx: &Receiver<HotkeyEvent>) -> Vec<HotkeyEvent> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn vertical_scroll_preserves_delta_buttons_and_signed_screen_position() {
        for delta in [-120i16, -15, 15, 120] {
            let (wp, lp) = wheel_params((delta as u32) << 16, -1920, -23, 0x7f);
            assert_eq!((wp >> 16) as i16, delta);
            assert_eq!(wp & 0xffff, 0x73);
            assert_eq!(lp as i16, -1920);
            assert_eq!((lp >> 16) as i16, -23);
        }
    }

    #[test]
    fn translate_in_any_modifier_order_once() {
        let c = VK_LCONTROL;
        let w = VK_RWIN;
        for shift in [VK_LSHIFT, VK_RSHIFT] {
            for keys in [
                [c, w, shift],
                [w, c, shift],
                [shift, w, c],
                [shift, c, w],
                [w, shift, c],
                [c, shift, w],
            ] {
                let (mut st, rx) = ctrl_win_state(HotkeyMode::HoldOrDoubleTap);
                st.picker = true;
                for key in keys {
                    assert!(!st.translation_chord());
                    st.on_key(key, true, 100);
                }
                st.on_key(shift, true, 105);
                assert!(st.translation_chord());
                for key in keys.into_iter().rev() {
                    st.on_key(key, false, 650);
                    assert!(!st.translation_chord());
                }
                assert_eq!(
                    drain(&rx),
                    vec![
                        HotkeyEvent::Start,
                        HotkeyEvent::Translate,
                        HotkeyEvent::Stop
                    ]
                );
            }
        }
    }

    #[test]
    fn command_on_second_tap_ends_on_release() {
        for (vk, command) in [
            (VK_LSHIFT, HotkeyEvent::Translate),
            (0x5A, HotkeyEvent::Recover),
        ] {
            let (mut st, rx) = ctrl_win_state(HotkeyMode::HoldOrDoubleTap);
            st.picker = true;
            st.on_key(VK_LCONTROL, true, 10);
            st.on_key(VK_LWIN, true, 20);
            st.on_key(VK_LWIN, false, 120);
            st.on_key(VK_LCONTROL, false, 130);
            drain(&rx);
            st.on_key(VK_LWIN, true, 200);
            st.on_key(VK_LCONTROL, true, 210);
            st.on_key(vk, true, 230);
            st.on_key(vk, false, 450);
            st.on_key(VK_LWIN, false, 480);
            assert_eq!(
                drain(&rx),
                vec![HotkeyEvent::Start, command, HotkeyEvent::Stop]
            );
        }
    }

    #[test]
    fn recovery_consumes_repeat_and_preserves_undo() {
        let (mut st, rx) = ctrl_win_state(HotkeyMode::HoldOrDoubleTap);
        st.picker = true;
        st.on_key(VK_LCONTROL, true, 10);
        assert_eq!(st.on_key(0x5A, true, 11), HookAction::Pass);
        st.on_key(0x5A, false, 12);
        st.on_key(VK_LWIN, true, 20);
        for at in [21, 25, 30] {
            assert_eq!(st.on_key(0x5A, true, at), HookAction::Consume);
        }
        st.on_key(VK_LCONTROL, false, 35);
        assert_eq!(st.on_key(0x5A, false, 36), HookAction::Consume);
        st.on_key(VK_LWIN, false, 40);
        assert_eq!(
            drain(&rx),
            vec![HotkeyEvent::Start, HotkeyEvent::Recover, HotkeyEvent::Stop]
        );
    }

    #[test]
    fn picker_shortcut_stays_in_recording() {
        let (mut st, rx) = ctrl_win_state(HotkeyMode::Hold);
        st.picker = true;
        st.on_key(VK_LCONTROL, true, 10);
        st.on_key(VK_LWIN, true, 20);
        for key in 0x31..=0x33 {
            assert_eq!(st.on_key(key, true, 110), HookAction::Consume);
            assert_eq!(st.on_key(key, true, 120), HookAction::Consume);
            if key == 0x33 {
                st.on_key(VK_LWIN, false, 510);
            }
            assert_eq!(st.on_key(key, false, 550), HookAction::Consume);
        }
        let mut events = vec![HotkeyEvent::Start];
        events.extend(crate::picker::Engine::ALL.map(HotkeyEvent::Select));
        events.push(HotkeyEvent::Stop);
        assert_eq!(drain(&rx), events);
        assert_eq!(st.on_key(0x31, true, 570), HookAction::Pass);
    }

    #[test]
    fn ctrl_win_hold_and_release_either_order_masks_win_release() {
        let (mut st, rx) = ctrl_win_state(HotkeyMode::HoldOrDoubleTap);
        // Press Ctrl then Win
        assert_eq!(st.on_key(VK_LCONTROL, true, 100), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, true, 110), HookAction::Pass);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Start]);

        // Release Win first -> Stop + MaskRelease
        assert_eq!(st.on_key(VK_LWIN, false, 600), HookAction::MaskRelease);
        assert_eq!(st.on_key(VK_LCONTROL, false, 620), HookAction::Pass);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Stop]);

        // Reverse order: Win then Ctrl, release Ctrl first then Win
        assert_eq!(st.on_key(VK_RWIN, true, 1200), HookAction::Pass);
        assert_eq!(st.on_key(VK_RCONTROL, true, 1210), HookAction::Pass);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Start]);

        assert_eq!(st.on_key(VK_RCONTROL, false, 1800), HookAction::Pass);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Stop]);
        assert_eq!(st.on_key(VK_RWIN, false, 1820), HookAction::MaskRelease);
        assert!(drain(&rx).is_empty());
    }

    #[test]
    fn ctrl_win_double_tap_locks_and_next_press_stops() {
        let (mut st, rx) = ctrl_win_state(HotkeyMode::HoldOrDoubleTap);
        // Tap 1 (120 ms)
        assert_eq!(st.on_key(VK_LCONTROL, true, 100), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, true, 110), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, false, 230), HookAction::MaskRelease);
        assert_eq!(st.on_key(VK_LCONTROL, false, 240), HookAction::Pass);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Start, HotkeyEvent::Stop]);

        // Tap 2 within 340 ms locks; auto-repeat ignored; releasing does not stop
        assert_eq!(st.on_key(VK_LCONTROL, true, 350), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, true, 360), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, true, 390), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, false, 450), HookAction::MaskRelease);
        assert_eq!(st.on_key(VK_LCONTROL, false, 460), HookAction::Pass);
        assert_eq!(st.state, CaptureState::Locked);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Start]);

        // Next Ctrl + Win press stops; releasing masks Win
        assert_eq!(st.on_key(VK_LCONTROL, true, 900), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, true, 910), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, false, 990), HookAction::MaskRelease);
        assert_eq!(st.on_key(VK_LCONTROL, false, 1000), HookAction::Pass);
        assert_eq!(st.state, CaptureState::Idle);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Stop]);
    }

    #[test]
    fn ctrl_win_third_key_cancels_without_masking() {
        let (mut st, rx) = ctrl_win_state(HotkeyMode::HoldOrDoubleTap);
        assert_eq!(st.on_key(VK_LCONTROL, true, 100), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, true, 110), HookAction::Pass);
        // Pressing 'D' turns Ctrl+Win into Win+Ctrl+D chord -> Cancel
        assert_eq!(st.on_key(0x44, true, 150), HookAction::Pass);
        assert_eq!(st.on_key(0x44, false, 170), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, false, 200), HookAction::Pass);
        assert_eq!(st.on_key(VK_LCONTROL, false, 210), HookAction::Pass);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Start, HotkeyEvent::Cancel]);

        // Next press recovers cleanly
        assert_eq!(st.on_key(VK_LCONTROL, true, 700), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, true, 710), HookAction::Pass);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Start]);
    }

    #[test]
    fn ctrl_win_ignores_when_shift_or_alt_held() {
        let (mut st, rx) = ctrl_win_state(HotkeyMode::HoldOrDoubleTap);
        assert_eq!(st.on_key(VK_LSHIFT, true, 100), HookAction::Pass);
        assert_eq!(st.on_key(VK_LCONTROL, true, 110), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, true, 120), HookAction::Pass);
        assert!(drain(&rx).is_empty());

        assert_eq!(st.on_key(VK_LWIN, false, 200), HookAction::Pass);
        assert_eq!(st.on_key(VK_LCONTROL, false, 210), HookAction::Pass);
        assert_eq!(st.on_key(VK_LSHIFT, false, 220), HookAction::Pass);

        assert_eq!(st.on_key(VK_LMENU, true, 300), HookAction::Pass);
        assert_eq!(st.on_key(VK_LCONTROL, true, 310), HookAction::Pass);
        assert_eq!(st.on_key(VK_LWIN, true, 320), HookAction::Pass);
        assert!(drain(&rx).is_empty());
    }

    #[test]
    fn alt_mode_hold_and_chord_cancel_still_works() {
        let (tx, rx) = mpsc::sync_channel(16);
        let cfg = HotkeyConfig {
            picker: false,
            trigger: HotkeyTrigger::Alt,
            alt: AltSide::Left,
            mode: HotkeyMode::Hold,
        };
        let mut st = HookState::new(tx, &cfg);
        assert_eq!(st.on_key(VK_LMENU, true, 100), HookAction::GuardAlt);
        assert_eq!(st.on_key(VK_LMENU, false, 500), HookAction::Pass);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Start, HotkeyEvent::Stop]);

        // Alt+Tab cancels
        assert_eq!(st.on_key(VK_LMENU, true, 700), HookAction::GuardAlt);
        assert_eq!(st.on_key(0x09, true, 720), HookAction::Pass);
        assert_eq!(st.on_key(VK_LMENU, false, 780), HookAction::Pass);
        assert_eq!(drain(&rx), vec![HotkeyEvent::Start, HotkeyEvent::Cancel]);
    }
}
