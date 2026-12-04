//! A click-through line under the Dot-scope HUD that shows the words Gemini Live
//! has heard so far, updating while the user is still speaking.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rune::{Color, Cx, El, OverlayHandle, OverlayOptions, OverlaySpec, ScreenEdge, TextStyle, row, text};

use crate::config::HudPosition;
use crate::hud::{BOTTOM_OFFSET, TOP_OFFSET, WINDOW};

/// Room for roughly a dozen words on one line.
pub const SIZE: (f32, f32) = (640.0, 46.0);
const PLATE_H: f32 = 34.0;
const PLATE_PAD: f32 = 16.0;
/// Space between the HUD plate and this line.
const HUD_GAP: f32 = 6.0;
const FADE: Duration = Duration::from_millis(140);

const PLATE_FILL: Color = Color {
    r: 0.055,
    g: 0.055,
    b: 0.065,
    a: 0.80,
};
const PLATE_BORDER: Color = Color {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.09,
};
const TEXT_COLOR: Color = Color {
    r: 0.97,
    g: 0.97,
    b: 0.98,
    a: 1.0,
};

const LINE_STYLE: TextStyle = TextStyle::new(13.5, 500.0);

#[derive(Default)]
pub struct Plate {
    words: String,
    shown: bool,
    position: HudPosition,
}

impl Plate {
    fn set_words(&mut self, words: String) {
        self.words = words;
    }

    fn blank(&self) -> bool {
        self.words.trim().is_empty()
    }
}

#[derive(Clone)]
pub struct LiveTextSender {
    overlay: OverlayHandle<Plate>,
    position: HudPosition,
    /// False once the dictation ended: late interim lines from the Live worker
    /// (the final transcript arrives after `Stop`) must not bring the plate back.
    open: Arc<AtomicBool>,
}

impl LiveTextSender {
    /// Starts a dictation: the plate accepts words again and starts empty.
    pub fn begin(&self) {
        self.open.store(true, Ordering::Release);
        let position = self.position;
        self.overlay.update(move |plate, tx| {
            plate.position = position;
            plate.words.clear();
            plate.shown = false;
            tx.instant();
        });
    }

    /// Shows `words`, the transcript so far. Ignored once the dictation ended.
    pub fn show(&self, words: &str) {
        if self.position == HudPosition::Hidden || !self.open.load(Ordering::Acquire) {
            return;
        }
        let words = words.trim().to_owned();
        if words.is_empty() {
            return;
        }
        let position = self.position;
        self.overlay.update(move |plate, tx| {
            plate.position = position;
            plate.set_words(words);
            tx.instant();
            plate.shown = true;
        });
        self.overlay.show();
    }

    /// Ends the dictation: the plate clears its words and fades out, and any
    /// interim line still in flight is dropped.
    pub fn end(&self) {
        if !self.open.swap(false, Ordering::AcqRel) {
            // Already ended for this dictation (Stop plus a discard both report it).
            return;
        }
        tracing::info!("cleared the live text plate");
        let overlay = self.overlay.clone();
        self.overlay.update(move |plate, tx| {
            plate.words.clear();
            plate.shown = false;
            tx.instant();
            overlay.fade_out(FADE);
        });
    }

    /// Follows a HUD position change from `config.json`.
    pub fn set_position(&self, position: HudPosition) {
        let overlay = self.overlay.clone();
        self.overlay.update(move |plate, _| {
            plate.position = position;
            if position == HudPosition::Hidden {
                plate.words.clear();
                plate.shown = false;
                overlay.hide();
            }
        });
        if position != HudPosition::Hidden {
            self.overlay
                .place(edge(position), margin(position));
        }
    }
}

fn edge(position: HudPosition) -> ScreenEdge {
    match position {
        HudPosition::Bottom => ScreenEdge::Bottom,
        _ => ScreenEdge::Top,
    }
}

/// Where the plate sits: just past the HUD, on the same edge.
fn margin(position: HudPosition) -> f32 {
    match position {
        HudPosition::Bottom => BOTTOM_OFFSET + WINDOW.1 + HUD_GAP,
        _ => TOP_OFFSET + WINDOW.1 + HUD_GAP,
    }
}

pub fn install<S: 'static>(app: &mut rune::App<S>, position: HudPosition) -> LiveTextSender {
    let spec = OverlaySpec {
        name: "hex-live-text",
        size: SIZE,
        edge: edge(position),
        margin: margin(position),
        align: rune::Align::Center,
        inset: 0.0,
        interactive: false,
        view,
    }
    .options(OverlayOptions {
        prewarm: true,
        display: rune::DisplayTarget::UnderPointer,
        ..OverlayOptions::default()
    })
    .srgb_blend(true)
    // Hidden, the plate holds no GPU surface (nor a window on Windows).
    .release_gpu_when_hidden();

    let overlay = app.overlay(
        spec,
        Plate {
            words: String::new(),
            shown: false,
            position,
        },
    );
    LiveTextSender {
        overlay,
        position,
        open: Arc::new(AtomicBool::new(false)),
    }
}

fn view(plate: &Plate, _: &mut Cx<Plate>) -> El {
    let root = row()
        .key("live-text")
        .w_full()
        .h_full()
        .center()
        .px(4.0);

    if plate.blank() || plate.position == HudPosition::Hidden || !plate.shown {
        return root;
    }

    let line = text(plate.words.trim().to_owned())
        .key("words")
        // The newest words stay in view; the start gives way with "…".
        .truncate_head()
        .font(LINE_STYLE)
        .color(TEXT_COLOR);

    root.child(
        row()
            .key("plate")
            .h(PLATE_H)
            .max_w(SIZE.0 - 8.0)
            .px(PLATE_PAD)
            .center_y()
            .radius(PLATE_H / 2.0)
            .fill(PLATE_FILL)
            .border(1.0, PLATE_BORDER)
            .child(line),
    )
}
