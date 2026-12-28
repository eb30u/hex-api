//! Small click-through Win32 overlay. Reuses the original dot model and animation.
//! No graphics adapter, shader pipeline or idle animation loop.
pub mod dot_scope;
pub mod indicator;
mod selector;
pub mod spring;
use crate::config::HudPosition;
pub use indicator::HudEvent;
use indicator::{DotFrame, IndicatorModel};
use std::{
    mem::zeroed,
    ptr::{null, null_mut},
    sync::mpsc,
    time::Instant,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::w,
};
pub mod live_text {
    pub type LiveTextSender = super::HudSender;
}
enum Action {
    Picker(crate::picker::Picker),
    Event(HudEvent),
    Position(HudPosition),
    Text(String),
    Open(bool),
}
#[derive(Clone)]
pub struct HudSender {
    tx: mpsc::Sender<Action>,
    hwnd: usize,
}
impl HudSender {
    pub fn picker(&self, p: crate::picker::Picker) {
        self.post(Action::Picker(p));
    }
    fn post(&self, a: Action) {
        if self.tx.send(a).is_ok() {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_APP, 0, 0);
            }
        }
    }
    pub fn send(&self, e: HudEvent) {
        self.post(Action::Event(e))
    }
    pub fn meter(&self, s: &[f32]) {
        if let Some(e) = HudEvent::meter(s) {
            self.send(e)
        }
    }
    pub fn set_position(&self, p: HudPosition) {
        self.post(Action::Position(p))
    }
    pub fn begin(&self) {
        self.post(Action::Open(true))
    }
    pub fn end(&self) {
        self.post(Action::Open(false))
    }
    pub fn show(&self, s: &str) {
        self.post(Action::Text(s.trim().to_owned()))
    }
}
pub fn install(pos: HudPosition) -> color_eyre::Result<HudSender> {
    let (tx, rx) = mpsc::channel();
    let (ready, reply) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("hex-native-hud".into())
        .spawn(move || unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let mut cls: WNDCLASSW = zeroed();
            cls.lpfnWndProc = Some(DefWindowProcW);
            cls.lpszClassName = w!("HexNativeIndicator");
            RegisterClassW(&cls);
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                cls.lpszClassName,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            if h.is_null() {
                let _ = ready.send(Err(std::io::Error::last_os_error()));
                return;
            }
            SetLayeredWindowAttributes(h, 0x00ff00ff, 255, LWA_COLORKEY | LWA_ALPHA);
            let _ = ready.send(Ok(h as usize));
            render(h, rx, pos);
            DestroyWindow(h);
        })?;
    Ok(HudSender {
        tx,
        hwnd: reply.recv()??,
    })
}
unsafe fn render(h: HWND, rx: mpsc::Receiver<Action>, mut pos: HudPosition) {
    unsafe {
        let mut model = IndicatorModel::new(Default::default());
        let mut msg = zeroed();
        let mut last = Instant::now();
        let mut open = false;
        let mut words = String::new();
        let mut animating = false;
        let mut visible = false;
        let mut font: HFONT = null_mut();
        let mut dpi = 0;
        let mut monitor: MONITORINFO = zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        let mut priming = false;
        let mut start = None;
        let mut follow = Instant::now();
        let mut selector = selector::Panel::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if selector.handle(&msg) {
                continue;
            }
            if msg.message != WM_APP && msg.message != WM_TIMER {
                DispatchMessageW(&msg);
                continue;
            }
            let now = Instant::now();
            let mut redraw = msg.message == WM_TIMER;
            while let Ok(a) = rx.try_recv() {
                match a {
                    Action::Picker(p) => {
                        selector.attach(p);
                        redraw = true;
                    }
                    Action::Event(e) => {
                        if !matches!(e, HudEvent::Meter { .. }) {
                            redraw = true;
                            priming = false
                        }
                        model.handle(e, now, false)
                    }
                    Action::Open(on) => {
                        open = on;
                        words.clear();
                        redraw = true;
                        if on {
                            priming = true;
                            start = Some(now);
                            model.handle(HudEvent::Started, now, false)
                        } else {
                            priming = false;
                        }
                    }
                    Action::Text(s) => {
                        if open {
                            words = s;
                            redraw = true
                        }
                    }
                    Action::Position(p) => {
                        pos = p;
                        redraw = true
                    }
                }
            }
            if !redraw {
                continue;
            }
            let frame = model.step(now, (now - last).as_secs_f32(), false);
            last = now;
            if !open || !model.active() || pos == HudPosition::Hidden {
                selector.hide();
            }
            let active = model.active() && pos != HudPosition::Hidden;
            if active != animating {
                if active {
                    SetTimer(h, 1, 30, None);
                } else {
                    KillTimer(h, 1);
                }
                animating = active;
            }
            if !active {
                if visible {
                    ShowWindow(h, SW_HIDE);
                    visible = false
                }
                if !font.is_null() {
                    DeleteObject(font);
                    font = null_mut();
                    dpi = 0;
                }
                continue;
            }
            if !visible || now.duration_since(follow).as_millis() > 300 {
                let mon = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
                GetMonitorInfoW(mon, &mut monitor);
                follow = now;
            }
            let r = monitor.rcWork;
            let d = GetDpiForWindow(GetForegroundWindow()).max(96);
            let scale = d as f32 / 96.;
            if dpi != d {
                if !font.is_null() {
                    DeleteObject(font);
                }
                font = CreateFontW(
                    -(15. * scale) as i32,
                    0,
                    0,
                    0,
                    500,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    4,
                    0,
                    w!("Segoe UI"),
                );
                dpi = d;
            }
            let width = (((if words.is_empty() { 180. } else { 640. }) * scale) as i32)
                .min(r.right - r.left);
            let geometry = Geometry::new(
                scale,
                width,
                selector.attached(),
                selector.extra_height(),
                !words.is_empty(),
                pos == HudPosition::Top,
            );
            let height = geometry.height;
            let x = r.left + (r.right - r.left - width) / 2;
            let y = if pos == HudPosition::Top {
                r.top + (12. * scale) as i32
            } else {
                r.bottom - height - (20. * scale) as i32
            };
            SetWindowPos(
                h,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOREDRAW,
            );
            paint(h, width, &geometry, scale, font, &frame, &words, priming);
            selector.show(
                r,
                x + geometry.button_x,
                y + geometry.bar_y,
                geometry.diameter,
                scale,
                pos == HudPosition::Top,
            );
            if !visible {
                ShowWindow(h, SW_SHOWNOACTIVATE);
                visible = true;
                paint(h, width, &geometry, scale, font, &frame, &words, priming);
            }
            if let Some(t) = start.take() {
                GdiFlush();
                tracing::info!(
                    elapsed_us = t.elapsed().as_micros() as u64,
                    "native HUD first draw"
                );
            }
        }
        if !font.is_null() {
            DeleteObject(font);
        }
    }
}

// Position the capsule and its round button as a single group. Subtitle width
// changes the transparent canvas only, never the button's screen coordinates.
struct Geometry {
    bar_x: i32,
    bar_y: i32,
    bar_width: i32,
    diameter: i32,
    button_x: i32,
    subtitle_y: i32,
    height: i32,
}

impl Geometry {
    fn new(scale: f32, width: i32, picker: bool, extra: i32, text: bool, top: bool) -> Self {
        let px = |n: i32| (n as f32 * scale).round() as i32;
        let diameter = px(selector::SIZE);
        let bar_width = px(108);
        let gap = px(5);
        let group = bar_width + if picker { gap + diameter } else { 0 };
        let bar_x = width / 2 - group / 2;
        let button_x = bar_x + bar_width + gap;
        let below = if text { px(42 + extra) } else { 0 };
        let height = diameter + 2 * px(4) + below;
        let bar_y = px(4) + if top { 0 } else { below };
        let subtitle_y = if top {
            bar_y + diameter + px(extra + 7)
        } else {
            px(3)
        };
        Self {
            bar_x,
            bar_y,
            bar_width,
            diameter,
            button_x,
            subtitle_y,
            height,
        }
    }
}

#[test]
fn picker_stays_aligned_when_text_arrives() {
    for scale in [1., 1.25, 1.5, 2.] {
        for top in [true, false] {
            for (text, extra) in [(false, 0), (true, 0), (true, 68)] {
                let w = ((if text { 640. } else { 180. }) * scale) as i32;
                let g = Geometry::new(scale, w, true, extra, text, top);
                assert_eq!(
                    g.button_x - g.bar_x - g.bar_width,
                    (5. * scale).round() as i32
                );
                assert!((g.bar_x + g.button_x + g.diameter - w).abs() <= 1);
                let inset = if top {
                    g.bar_y
                } else {
                    g.height - g.bar_y - g.diameter
                };
                assert_eq!(inset, (4. * scale).round() as i32);
                if text {
                    let extension = (extra as f32 * scale).round() as i32;
                    assert!(if top {
                        g.subtitle_y > g.bar_y + g.diameter + extension
                    } else {
                        g.subtitle_y + ((36. * scale) as i32) < g.bar_y - extension
                    });
                }
            }
        }
    }
}
unsafe fn paint(
    h: HWND,
    w: i32,
    geometry: &Geometry,
    s: f32,
    font: HFONT,
    f: &DotFrame,
    words: &str,
    priming: bool,
) {
    unsafe {
        let hgt = geometry.height;
        let screen = GetDC(h);
        if screen.is_null() {
            return;
        }
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, hgt);
        if dc.is_null() || bmp.is_null() {
            DeleteDC(dc);
            DeleteObject(bmp);
            ReleaseDC(h, screen);
            return;
        }
        let old = SelectObject(dc, bmp);
        let brush = GetStockObject(DC_BRUSH);
        SelectObject(dc, brush);
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, 0xff00ff);
        FillRect(
            dc,
            &RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: hgt,
            },
            brush,
        );
        let px = |v: f32| (v * s).round() as i32;
        let cx = geometry.bar_x + geometry.bar_width / 2;
        let cy = geometry.bar_y + geometry.diameter / 2;
        let half = geometry.bar_width / 2 - px(6.);
        SetDCPenColor(dc, 0x191919);
        SetDCBrushColor(dc, 0);
        RoundRect(
            dc,
            geometry.bar_x,
            geometry.bar_y,
            geometry.bar_x + geometry.bar_width,
            geometry.bar_y + geometry.diameter,
            geometry.diameter,
            geometry.diameter,
        );
        SelectObject(dc, GetStockObject(NULL_PEN));
        let palette = dot_scope::palette(true, &f.pose, f.tuning.saturation);
        for (i, dot) in f.dots.iter().enumerate() {
            let col = i % f.columns;
            let row = i / f.columns;
            if row >= f.rows {
                break;
            }
            let x = cx + px((col as f32 - (f.columns - 1) as f32 / 2.) * f.tuning.spacing);
            let y = cy + px((row as f32 - (f.rows - 1) as f32 / 2.) * f.tuning.spacing);
            if (x - cx).abs() > half - px(2.) {
                continue;
            }
            let intensity = if priming {
                if row == f.rows / 2 && col.abs_diff(f.columns / 2) <= 2 {
                    1.
                } else {
                    0.
                }
            } else {
                (dot[0] as f32 / 65535.).sqrt()
            };
            let color = if priming {
                [255., 185., 70.]
            } else if f.pose.fail > 0.3 {
                [255., 90., 88.]
            } else if f.pose.done > 0.5 {
                [85., 245., 165.]
            } else {
                palette.core.map(|c| 255. * c)
            };
            let mut rgb = 0;
            for (k, v) in color.iter().enumerate() {
                rgb |= ((40. + (v - 40.) * intensity) as u32) << (k * 8);
            }
            SetDCBrushColor(dc, rgb);
            let a = px(0.6 + intensity * 0.42).max(1);
            Rectangle(dc, x - a, y - a, x + a, y + a);
        }
        if !words.is_empty() {
            SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0xf8f8f8);
            let mut text: Vec<u16> = words
                .chars()
                .rev()
                .take(100)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>()
                .encode_utf16()
                .collect();
            let mut size: SIZE = zeroed();
            let pad = px(16.);
            while !text.is_empty() {
                GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size);
                if size.cx <= w - 2 * pad {
                    break;
                }
                text.remove(0);
                if text.first().is_some_and(|c| (0xdc00..=0xdfff).contains(c)) {
                    text.remove(0);
                }
            }
            let left = (w - size.cx) / 2;
            let mut rect = RECT {
                left: 0,
                right: w,
                top: geometry.subtitle_y,
                bottom: geometry.subtitle_y + px(36.),
            };
            SelectObject(dc, GetStockObject(DC_PEN));
            SetDCBrushColor(dc, 0);
            RoundRect(
                dc,
                left - pad,
                rect.top,
                w - left + pad,
                rect.bottom,
                px(22.),
                px(22.),
            );
            let rtl = words
                .chars()
                .find(|c| c.is_alphabetic())
                .is_some_and(|c| matches!(c, '\u{590}'..='\u{8ff}'));
            DrawTextW(
                dc,
                text.as_mut_ptr(),
                text.len() as i32,
                &mut rect,
                DT_CENTER
                    | DT_SINGLELINE
                    | DT_VCENTER
                    | DT_NOPREFIX
                    | if rtl { DT_RTLREADING } else { 0 },
            );
        }
        BitBlt(screen, 0, 0, w, hgt, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(h, screen);
    }
}

#[test]
fn overlay_cycle_without_capture() {
    use std::{thread::sleep, time::Duration};
    let hud = install(HudPosition::Top).unwrap();
    let h = hud.hwnd as HWND;
    let t = Instant::now();
    hud.begin();
    while unsafe { IsWindowVisible(h) } == 0 && t.elapsed() < Duration::from_secs(2) {
        sleep(Duration::from_millis(1));
    }
    assert_ne!(unsafe { IsWindowVisible(h) }, 0);
    println!("First overlay visible after {:?}", t.elapsed());
    hud.send(HudEvent::Started);
    hud.show("آزمایش نمایش متن فارسی • Hex API");
    sleep(Duration::from_millis(300));
    unsafe {
        let mut r: RECT = zeroed();
        GetWindowRect(h, &mut r);
        assert!(r.right - r.left >= 600 && r.bottom - r.top >= 80);
        let dc = GetDC(h);
        let center = GetPixel(dc, (r.right - r.left) / 2, (r.bottom - r.top) * 3 / 4);
        ReleaseDC(h, dc);
        assert_ne!(center, 0xffffffff);
        assert_ne!(center, 0xff00ff);
    }
    hud.end();
    hud.send(HudEvent::Submitted { job_id: 1 });
    sleep(Duration::from_millis(180));
    hud.send(HudEvent::JobCompleted { job_id: 1 });
    sleep(Duration::from_millis(1400));
    assert_eq!(unsafe { IsWindowVisible(h) }, 0);
}
