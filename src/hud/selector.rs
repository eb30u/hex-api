use super::*;
use crate::picker::{Engine, Picker, View};

pub(super) const SIZE: i32 = 34;
const STEP: i32 = 34;
const ICON_SIZE: i32 = 18;
const ICONS: [&[u8; 48 * 48]; 3] = [
    include_bytes!("../../resources/picker/gap.mask"),
    include_bytes!("../../resources/picker/gemini.mask"),
    include_bytes!("../../resources/picker/telegram.mask"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Toggle,
    Engine(Engine),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    x: i32,
    y: i32,
    scale: f32,
    expanded: bool,
    up: bool,
}

impl Layout {
    fn px(self, value: i32) -> i32 {
        (value as f32 * self.scale).round() as i32
    }

    fn height(self) -> i32 {
        SIZE + if self.expanded { 2 * STEP } else { 0 }
    }

    fn center(self, button: Button) -> i32 {
        let step = match button {
            Button::Toggle => 0,
            Button::Engine(engine) => engine as i32,
        };
        SIZE / 2 + step * STEP
    }

    fn buttons(self) -> impl Iterator<Item = Button> {
        std::iter::once(Button::Toggle)
            .filter(move |_| !self.expanded)
            .chain(
                Engine::ALL
                    .into_iter()
                    .filter(move |_| self.expanded)
                    .map(Button::Engine),
            )
    }

    fn hit(self, x: i32, y: i32) -> Option<Button> {
        let dx = x as f32 / self.scale - SIZE as f32 / 2.;
        self.buttons().find(|button| {
            let dy = y as f32 / self.scale - self.center(*button) as f32;
            let radius = if self.expanded { 16. } else { SIZE as f32 / 2. };
            dx * dx + dy * dy <= radius * radius
        })
    }
}

#[derive(Default)]
pub(super) struct Panel {
    hwnd: HWND,
    picker: Option<Picker>,
    expanded: bool,
    dirty: bool,
    last: Option<(View, Option<Button>, Layout)>,
}

unsafe extern "system" fn procedure(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE as LRESULT;
    }
    unsafe { DefWindowProcW(h, msg, w, l) }
}

impl Panel {
    pub fn attached(&self) -> bool {
        self.picker.is_some()
    }

    pub fn extra_height(&self) -> i32 {
        if self.attached() && self.expanded {
            2 * STEP
        } else {
            0
        }
    }

    pub fn attach(&mut self, picker: Picker) {
        self.picker = Some(picker);
        self.last = None;
        self.expanded = false;
    }
    pub fn hide(&mut self) {
        if self.picker.take().is_some() && !self.hwnd.is_null() {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
    pub fn handle(&mut self, msg: &MSG) -> bool {
        if msg.hwnd != self.hwnd || self.hwnd.is_null() {
            return false;
        }
        match msg.message {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let x = msg.lParam as i16 as i32;
                let y = (msg.lParam >> 16) as i16 as i32;
                if let Some(menu) = &self.picker
                    && let Some(button) = self.last.and_then(|(_, _, layout)| layout.hit(x, y))
                {
                    match button {
                        Button::Toggle => self.expanded = !self.expanded,
                        Button::Engine(engine) if menu.view().enabled(engine) => {
                            menu.select(engine);
                            self.expanded = false;
                        }
                        Button::Engine(_) => {}
                    }
                }
                true
            }
            WM_PAINT => {
                self.dirty = true;
                false
            }
            _ => false,
        }
    }
    pub fn show(
        &mut self,
        work: RECT,
        right: i32,
        top: i32,
        bar_height: i32,
        scale: f32,
        at_top: bool,
    ) {
        let Some(p) = &self.picker else { return };
        let view = p.view();
        if !view.active {
            self.hide();
            return;
        }
        let mut layout = Layout {
            x: 0,
            y: 0,
            scale,
            expanded: self.expanded,
            up: !at_top,
        };
        let width = layout.px(SIZE);
        let height = layout.px(layout.height());
        let anchor = top + (bar_height - width) / 2;
        layout.x = right.min(work.right - width - layout.px(4)).max(work.left);
        layout.y = if layout.up {
            anchor + width - height
        } else {
            anchor
        };
        layout.y = layout
            .y
            .clamp(work.top, (work.bottom - height).max(work.top));
        let Layout { x, y, .. } = layout;
        unsafe {
            if self.hwnd.is_null() {
                let mut class: WNDCLASSW = zeroed();
                class.lpszClassName = w!("HexDictationPicker");
                class.lpfnWndProc = Some(procedure);
                class.hCursor = LoadCursorW(null_mut(), IDC_HAND);
                RegisterClassW(&class);
                self.hwnd = CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                    class.lpszClassName,
                    w!("Hex speech models"),
                    WS_POPUP,
                    x,
                    y,
                    width,
                    height,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                );
                if self.hwnd.is_null() {
                    return;
                }
            }
            let h = self.hwnd;
            let mut cursor = POINT::default();
            let hover = if GetCursorPos(&mut cursor) != 0 {
                layout.hit(cursor.x - x, cursor.y - y)
            } else {
                None
            };
            let signature = (view, hover, layout);
            if self.last == Some(signature) && !self.dirty {
                return;
            }
            if self.last.is_none_or(|(_, _, previous)| layout != previous) {
                let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, width, width);
                if !region.is_null() && SetWindowRgn(h, region, 0) == 0 {
                    DeleteObject(region);
                }
                SetWindowPos(
                    h,
                    HWND_TOPMOST,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            self.last = Some(signature);
            self.dirty = false;
            let screen = GetDC(h);
            if screen.is_null() {
                return;
            }
            let dc = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            if !dc.is_null() && !bitmap.is_null() {
                let old = SelectObject(dc, bitmap);
                draw(dc, layout, view, hover);
                BitBlt(screen, 0, 0, width, height, dc, 0, 0, SRCCOPY);
                SelectObject(dc, old);
            }
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            if !dc.is_null() {
                DeleteDC(dc);
            }
            ReleaseDC(h, screen);
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe fn draw(dc: HDC, layout: Layout, state: View, hover: Option<Button>) {
    let px = |v| layout.px(v);
    unsafe {
        let saved = SaveDC(dc);
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, 0);
        SetDCPenColor(dc, 0x191919);
        RoundRect(dc, 0, 0, px(SIZE), px(layout.height()), px(SIZE), px(SIZE));
        for button in layout.buttons() {
            let engine = match button {
                Button::Toggle => state.selected,
                Button::Engine(engine) => engine,
            };
            let enabled = state.enabled(engine);
            let selected = button == Button::Engine(state.selected);
            let hovered = hover == Some(button) && enabled;
            let bg = if selected {
                52
            } else if hovered {
                36
            } else {
                0
            };
            let fg = if !enabled {
                76
            } else if selected || hovered || !layout.expanded {
                255
            } else {
                175
            };
            let cy = layout.center(button);
            if selected || hovered {
                SetDCBrushColor(dc, bg * 0x010101);
                SetDCPenColor(dc, bg * 0x010101);
                Ellipse(dc, px(3), px(cy - 14), px(SIZE - 3), px(cy + 14));
            }
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = 48;
            info.bmiHeader.biHeight = -48;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut pixels = [0u32; 48 * 48];
            let i = engine as usize;
            for (pixel, &alpha) in pixels.iter_mut().zip(ICONS[i]) {
                let opacity = u32::from(alpha);
                let gray = (fg * opacity + bg * (255 - opacity)) / 255;
                *pixel = gray * 0x010101;
            }
            SetStretchBltMode(dc, HALFTONE);
            StretchDIBits(
                dc,
                px((SIZE - ICON_SIZE) / 2),
                px(cy - ICON_SIZE / 2),
                px(ICON_SIZE),
                px(ICON_SIZE),
                0,
                0,
                48,
                48,
                pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
        RestoreDC(dc, saved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hit_regions_respect_dpi_and_gaps() {
        for scale in [1., 1.25, 1.5, 2.] {
            for up in [false, true] {
                let mut layout = Layout {
                    x: 0,
                    y: 0,
                    scale,
                    expanded: false,
                    up,
                };
                assert_eq!(
                    layout.hit(layout.px(19), layout.px(19)),
                    Some(Button::Toggle)
                );
                assert_eq!(layout.hit(layout.px(19), layout.px(53)), None);
                layout.expanded = true;
                assert_eq!(layout.buttons().count(), 3);
                for button in layout.buttons() {
                    assert_eq!(
                        layout.hit(layout.px(19), layout.px(layout.center(button))),
                        Some(button)
                    );
                }
                assert_eq!(layout.hit(0, 0), None);
            }
        }
    }

    #[test]
    #[ignore = "run on an isolated non-input desktop"]
    fn native_panel_selects_without_activation() {
        use crate::cloud::{Profile, Provider};
        use crate::config::Config;

        let mut config = Config::default();
        config.cloud_stt.profiles.push(Profile {
            id: "mock".into(),
            name: "Mock".into(),
            provider: Provider::Gemini,
            endpoint: "https://example.org/v1".into(),
            model: "mock".into(),
            language: String::new(),
            api_keys: vec!["dummy-key".into()],
        });
        let picker = Picker::default();
        picker.begin(&config);
        let previous = unsafe { GetForegroundWindow() };
        let mut panel = Panel::default();
        panel.attach(picker.clone());
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1200,
            bottom: 900,
        };
        panel.show(monitor, 300, 40, 42, 1., true);
        unsafe {
            assert_ne!(IsWindowVisible(panel.hwnd), 0);
            assert_eq!(
                SendMessageW(panel.hwnd, WM_MOUSEACTIVATE, 0, 0),
                MA_NOACTIVATE as LRESULT
            );
        }
        let click = |panel: &Panel, button| MSG {
            hwnd: panel.hwnd,
            message: WM_LBUTTONDOWN,
            lParam: ((panel.last.unwrap().2.center(button) << 16) | SIZE / 2) as LPARAM,
            ..Default::default()
        };
        assert!(panel.handle(&click(&panel, Button::Toggle)));
        panel.show(monitor, 300, 40, 42, 1., true);
        assert_eq!(panel.last.unwrap().2.height(), SIZE + STEP * 2);
        assert!(panel.handle(&click(&panel, Button::Engine(Engine::Gemini))));
        panel.show(monitor, 300, 40, 42, 1., true);
        assert_eq!(panel.last.unwrap().2.height(), SIZE);
        assert_eq!(picker.close(), Engine::Gemini);
        assert_eq!(unsafe { GetForegroundWindow() }, previous);
        panel.show(monitor, 300, 40, 42, 1., true);
        assert_eq!(unsafe { IsWindowVisible(panel.hwnd) }, 0);
    }
}
