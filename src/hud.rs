//! The Windows Dot-scope listening HUD: a click-through Rune overlay drawn on the GPU.

pub mod dot_scope;
pub mod indicator;
pub mod live_text;
pub mod spring;
mod watch;
mod windows_pacing;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::compose::{Compositor, Frame};
use rune::{Cx, El, LiveRegion, OverlayHandle, OverlayOptions, OverlaySpec, ScreenEdge, el};

use crate::config::HudPosition;
use crate::hud::dot_scope::MAX_DOTS;
pub use indicator::{DotFrame, HudEvent, IndicatorModel};
use watch::{FirstFrameCheck, Watch};

pub const TOP_OFFSET: f32 = 12.0;
pub const BOTTOM_OFFSET: f32 = 24.0;
pub const WINDOW: (f32, f32) = (304.0, 80.0);
const FOLLOW_EVERY: Duration = Duration::from_millis(250);
const RESHOW_AFTER: Duration = Duration::from_millis(250);
const EXIT_FADE: Duration = Duration::from_millis(120);
const GPU_IDLE: Duration = Duration::ZERO;
const PAINTER_IDLE: Duration = Duration::from_secs(5 * 60);

#[derive(Clone)]
pub struct HudSender {
    overlay: OverlayHandle<Hud>,
    watch: Arc<Mutex<Watch>>,
}

impl HudSender {
    pub fn send(&self, event: HudEvent) {
        if matches!(&event, HudEvent::Meter { .. }) {
            self.overlay
                .update_if(move |hud, _| windows_pacing::meter_update(hud, event));
            return;
        }
        self.overlay.update(move |hud, _| hud.handle(event));
    }

    pub fn meter(&self, samples: &[f32]) {
        if let Some(event) = HudEvent::meter(samples) {
            self.send(event);
        }
    }

    pub fn set_position(&self, position: HudPosition) {
        self.watch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .position = position;
        self.overlay
            .update(move |hud, _| hud.set_position(position));
    }

    pub fn poll_watch(&self) {
        let mut watch = self.watch.lock().unwrap_or_else(|e| e.into_inner());
        let surface = self.overlay.surface_description();
        if !watch.described
            && let Some(surface) = &surface
        {
            tracing::info!(%surface, "dictation HUD surface");
            watch.described = true;
        }
        let failure = self.overlay.failure();
        let FirstFrameCheck {
            reason,
            hide,
            backoff,
        } = watch.first_frame.poll(
            Instant::now(),
            self.overlay.surface_stats().totals.presents,
            failure.as_deref(),
            surface.as_deref(),
        );
        if let Some(cooldown) = backoff {
            tracing::warn!(
                cooldown_secs = cooldown.as_secs(),
                failures = watch.first_frame.failed_attempts(),
                "dictation HUD backing off after presenting no frame"
            );
        }
        if let Some(reason) = &reason
            && watch.logged.as_deref() != Some(reason.as_str())
        {
            tracing::error!(%reason, "dictation HUD could not show");
            watch.logged = Some(reason.clone());
        }
        if let Some(hide) = hide {
            drop(watch);
            let watch = self.watch.clone();
            let overlay = self.overlay.clone();
            self.overlay.update(move |hud, _| {
                let watch = watch.lock().unwrap_or_else(|e| e.into_inner());
                if watch
                    .first_frame
                    .should_apply_hide(hide, overlay.surface_stats().totals.presents)
                {
                    drop(watch);
                    hud.hide();
                    hud.reshown = true;
                    hud.last_drawn = Some(Instant::now());
                }
            });
        }
    }
}

#[derive(Default)]
enum HudPresence {
    #[default]
    Hidden,
    Shown {
        edge_placed: Option<HudPosition>,
    },
}

pub struct Hud {
    model: IndicatorModel,
    drawn: Option<DotFrame>,
    position: HudPosition,
    this: Option<OverlayHandle<Hud>>,
    presence: HudPresence,
    reduce: bool,
    animating: Arc<AtomicBool>,
    gpu: Arc<Mutex<GpuSlot>>,
    watch: Arc<Mutex<Watch>>,
    last_drawn: Option<Instant>,
    armed: bool,
    polled_at: Option<Instant>,
    stepped_at: Option<Instant>,
    reshown: bool,
    followed: Option<Instant>,
}

impl Hud {
    fn is_shown(&self) -> bool {
        matches!(self.presence, HudPresence::Shown { .. })
    }

    fn clear_placement(&mut self) {
        if self.is_shown() {
            self.presence = HudPresence::Shown { edge_placed: None };
        }
    }

    fn follow_pointer(&mut self, now: Instant) {
        if !self.is_shown() || self.followed.is_some_and(|at| now < at + FOLLOW_EVERY) {
            return;
        }
        self.followed = Some(now);
        if let Some(overlay) = &self.this {
            overlay.refollow_pointer();
        }
        self.sync_placement();
    }

    fn handle(&mut self, event: HudEvent) {
        let starts = matches!(&event, HudEvent::Started);
        let meter = matches!(&event, HudEvent::Meter { .. });
        if starts {
            self.clear_placement();
            self.last_drawn = Some(Instant::now());
            self.reshown = false;
            if let Some(overlay) = &self.this {
                let presents = overlay.surface_stats().totals.presents;
                let mut watch = self.watch.lock().unwrap_or_else(|e| e.into_inner());
                if watch.position != HudPosition::Hidden
                    && !watch.first_frame.start(Instant::now(), presents)
                {
                    self.reshown = true;
                }
            }
        }
        self.model.handle(event, Instant::now(), self.reduce);
        self.animating.store(true, Ordering::Release);
        if meter
            && self.model.recording()
            && !self.reshown
            && self
                .last_drawn
                .is_some_and(|at| Instant::now().saturating_duration_since(at) >= RESHOW_AFTER)
            && !self.show_blocked(Instant::now())
        {
            self.reshown = true;
            self.reveal(false);
        }
        if starts {
            self.reveal(true);
        } else if !meter {
            self.sync_placement();
        }
    }

    fn set_position(&mut self, position: HudPosition) {
        self.position = position;
        self.sync_placement();
    }

    fn show_blocked(&self, now: Instant) -> bool {
        let watch = self.watch.lock().unwrap_or_else(|e| e.into_inner());
        watch.first_frame.backing_off(now) || watch.first_frame.failed()
    }

    fn apply_placement(&mut self, overlay: &OverlayHandle<Hud>, position: HudPosition) {
        let (edge, margin) = match position {
            HudPosition::Bottom => (ScreenEdge::Bottom, BOTTOM_OFFSET),
            _ => (ScreenEdge::Top, TOP_OFFSET),
        };
        if let HudPresence::Shown { edge_placed } = &mut self.presence
            && *edge_placed != Some(position)
        {
            overlay.place(edge, margin);
            *edge_placed = Some(position);
        }
    }

    fn reveal(&mut self, fresh_start: bool) {
        let Some(overlay) = self.this.clone() else {
            return;
        };
        if self.position == HudPosition::Hidden {
            overlay.hide();
            self.hide();
            return;
        }
        if self.show_blocked(Instant::now()) {
            if fresh_start || !self.is_shown() {
                overlay.hide();
                self.hide();
            }
            return;
        }
        if fresh_start || !self.is_shown() {
            self.presence = HudPresence::Shown { edge_placed: None };
        }
        self.apply_placement(&overlay, self.position);
        overlay.show();
    }

    fn sync_placement(&mut self) {
        if !self.is_shown() {
            return;
        }
        let Some(overlay) = self.this.clone() else {
            return;
        };
        if self.position == HudPosition::Hidden {
            overlay.hide();
            self.hide();
            return;
        }
        self.apply_placement(&overlay, self.position);
    }

    fn fade_out(&mut self) {
        self.dismiss(true);
    }

    fn hide(&mut self) {
        self.dismiss(false);
    }

    fn dismiss(&mut self, fade: bool) {
        self.armed = false;
        self.polled_at = None;
        self.stepped_at = None;
        let was_shown = self.is_shown();
        self.presence = HudPresence::Hidden;
        if was_shown {
            if let Some(overlay) = &self.this {
                if fade {
                    overlay.fade_out(EXIT_FADE);
                } else {
                    overlay.hide();
                }
            }
            release_painter(&self.gpu);
        }
    }
}

pub fn install<S: 'static>(app: &mut rune::App<S>, position: HudPosition) -> HudSender {
    let animating = Arc::new(AtomicBool::new(false));
    let model = IndicatorModel::new(dot_scope::Tuning::default());
    let gpu: Arc<Mutex<GpuSlot>> = Arc::default();
    let watch = Arc::new(Mutex::new(Watch {
        position,
        ..Watch::default()
    }));
    let configured = OverlaySpec {
        name: "hex-hud",
        size: WINDOW,
        edge: match position {
            HudPosition::Bottom => ScreenEdge::Bottom,
            _ => ScreenEdge::Top,
        },
        margin: match position {
            HudPosition::Bottom => BOTTOM_OFFSET,
            _ => TOP_OFFSET,
        },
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
    .release_gpu_after(GPU_IDLE)
    .poll(windows_pacing::poll);

    let overlay = app.overlay(
        configured.compositor(HudCompositor { gpu: gpu.clone() }),
        Hud {
            model,
            drawn: None,
            position,
            this: None,
            presence: HudPresence::Hidden,
            reduce: false,
            animating,
            gpu,
            watch: watch.clone(),
            last_drawn: None,
            armed: false,
            polled_at: None,
            stepped_at: None,
            reshown: false,
            followed: None,
        },
    );
    let this = overlay.clone();
    overlay.update(move |hud, _| hud.this = Some(this));
    HudSender { overlay, watch }
}

fn view(hud: &Hud, _: &mut Cx<Hud>) -> El {
    let status = hud.model.status().unwrap_or("");
    el().key("hud")
        .w_full()
        .h_full()
        .role("status")
        .label(status)
        .description("Dictation")
        .live_region(LiveRegion::Polite)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DotUniforms {
    resolution: [f32; 2],
    backing_scale: f32,
    width: f32,
    height: f32,
    opacity: f32,
    scale: f32,
    softness: f32,
    pitch: f32,
    columns: f32,
    rows: f32,
    glow: f32,
    grid: f32,
    live: f32,
    cool: f32,
    dark: f32,
    base: [f32; 4],
    core: [f32; 4],
    plate: [f32; 4],
    rim: [f32; 4],
    shadow: [f32; 4],
    plate_layout: [f32; 4],
    island: [f32; 4],
    field: [f32; 4],
    ears: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<DotUniforms>() == 208);
const DOT_UNIFORM_BYTES: u32 = std::mem::size_of::<DotUniforms>() as u32;
const DOT_BYTES: u64 = (MAX_DOTS * 4) as u64;
const DOT_UNIFORM_BINDING: &str = "@group(0) @binding(0) var<uniform> u: DotUniforms;";

impl DotUniforms {
    fn new(frame: &DotFrame, target: Target) -> Self {
        let pose = &frame.pose;
        let colors = dot_scope::palette(true, pose, frame.tuning.saturation);
        let rgba = |c: [f32; 3]| [c[0], c[1], c[2], 1.0];
        Self {
            resolution: [target.viewport[2], target.viewport[3]],
            backing_scale: target.scale,
            width: pose.width,
            height: pose.height,
            opacity: pose.opacity,
            scale: pose.scale,
            softness: pose.softness,
            pitch: frame.tuning.spacing,
            columns: frame.columns as f32,
            rows: frame.rows as f32,
            glow: pose.glow,
            grid: pose.grid,
            live: pose.live,
            cool: pose.cool,
            dark: 1.0,
            base: rgba(colors.base),
            core: rgba(colors.core),
            plate: colors.plate,
            rim: colors.rim,
            shadow: colors.shadow,
            plate_layout: [0.0, 0.0, 1.0, 0.0],
            island: [0.0; 4],
            field: [pose.height / 2.0, 0.0, 0.0, 0.0],
            ears: [pose.done, pose.fail, pose.shift, 0.0],
        }
    }
}

fn bytes<T: Copy>(value: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts((value as *const T).cast(), std::mem::size_of::<T>()) }
}

fn packed_dots(frame: &DotFrame) -> Vec<u8> {
    frame
        .dots
        .iter()
        .take(MAX_DOTS)
        .flat_map(|[power, fresh]| [power.to_le_bytes(), fresh.to_le_bytes()])
        .flatten()
        .collect()
}

#[derive(Clone, Copy)]
struct Target {
    viewport: [f32; 4],
    scale: f32,
}

impl Target {
    fn whole(size: (u32, u32), scale: f32) -> Self {
        Self {
            viewport: [0.0, 0.0, size.0 as f32, size.1 as f32],
            scale,
        }
    }
}

struct HudCompositor {
    gpu: Arc<Mutex<GpuSlot>>,
}

#[derive(Default)]
struct GpuSlot {
    painter: Option<(rune::compose::DeviceKey, Painter)>,
    generation: u64,
    releasing: Option<u64>,
}

fn release_painter(gpu: &Arc<Mutex<GpuSlot>>) {
    let mut slot = gpu.lock().unwrap_or_else(|e| e.into_inner());
    let generation = slot.generation;
    if slot.painter.is_none() || slot.releasing == Some(generation) {
        return;
    }
    slot.releasing = Some(generation);
    drop(slot);
    let slot = gpu.clone();
    let _ = std::thread::Builder::new()
        .name("hud-release".into())
        .spawn(move || {
            std::thread::sleep(PAINTER_IDLE);
            let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
            if slot.generation == generation {
                slot.painter = None;
            }
            if slot.releasing == Some(generation) {
                slot.releasing = None;
            }
        });
}

impl Compositor<Hud> for HudCompositor {
    fn features(&self) -> wgpu::Features {
        Painter::FEATURES
    }

    fn animating(&self) -> bool {
        false
    }

    fn render(&mut self, f: &mut Frame<'_, Hud>) {
        let reduce = f.rt.reduced_motion;
        let target = Target::whole(f.size, f.rt.env.scale);
        let hud = &mut f.rt.state;
        hud.reduce = reduce;
        let now = Instant::now();
        if hud.model.active() {
            let dt = windows_pacing::wall_dt(hud.stepped_at, now, f.dt as f32);
            hud.drawn = Some(hud.model.step(now, dt, reduce));
            hud.stepped_at = Some(now);
        }
        let active = hud.model.active();
        hud.animating.store(active, Ordering::Release);
        if active {
            hud.follow_pointer(Instant::now());
        } else {
            hud.fade_out();
            drop(clear_pass(f.encoder, f.target));
            return;
        }
        let Some(drawn) = hud.drawn.take() else {
            drop(clear_pass(f.encoder, f.target));
            return;
        };
        hud.last_drawn = Some(now);
        let mut gpu = self.gpu.lock().unwrap_or_else(|e| e.into_inner());
        gpu.generation = gpu.generation.wrapping_add(1);
        if gpu
            .painter
            .as_ref()
            .is_none_or(|(device, painter)| *device != f.device_key() || painter.format != f.format)
        {
            tracing::info!(gpu = %rune::describe_gpu(f.device), "HUD draws");
            gpu.painter = Some((f.device_key(), Painter::new(f.device, f.format)));
        }
        let painter = &gpu.painter.as_ref().expect("created above").1;
        let uniforms = painter.write(&drawn, target, |buffer, data| {
            f.write_buffer(buffer, 0, data);
        });
        painter.draw(f.encoder, f.target, &uniforms);
        drop(gpu);
        f.rt.state.drawn = Some(drawn);
    }
}

pub struct Painter {
    format: wgpu::TextureFormat,
    dot_uniforms: Option<wgpu::Buffer>,
    dots: wgpu::Buffer,
    bind: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
}

impl Painter {
    pub const FEATURES: wgpu::Features = wgpu::Features::IMMEDIATES;

    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Painter {
        let immediates = device.features().contains(wgpu::Features::IMMEDIATES)
            && device.limits().max_immediate_size >= DOT_UNIFORM_BYTES;
        let source = include_str!("hud/rune_hud.wgsl");
        let source = if immediates {
            source.replace(DOT_UNIFORM_BINDING, "var<immediate> u: DotUniforms;")
        } else {
            source.to_owned()
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hex hud"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let buffer = |label, size: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let dot_uniforms =
            (!immediates).then(|| buffer("hex hud dot uniforms", u64::from(DOT_UNIFORM_BYTES)));
        let dots = buffer("hex hud dots", DOT_BYTES);
        let entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let mut entries = vec![entry(1)];
        let mut bindings = vec![wgpu::BindGroupEntry {
            binding: 1,
            resource: dots.as_entire_binding(),
        }];
        if let Some(buffer) = &dot_uniforms {
            entries.push(entry(0));
            bindings.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            });
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hex hud"),
            entries: &entries,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hex hud"),
            layout: &layout,
            entries: &bindings,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("hex hud"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: if immediates { DOT_UNIFORM_BYTES } else { 0 },
        });
        let constants = [
            ("linear_target", f64::from(format.is_srgb())),
            ("dots_only", 0.0),
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("dot_scope_fragment"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("indicator_vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("dot_scope_fragment"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &constants,
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Painter {
            format,
            dot_uniforms,
            dots,
            bind,
            pipeline,
        }
    }

    fn write(
        &self,
        frame: &DotFrame,
        target: Target,
        mut write: impl FnMut(&wgpu::Buffer, &[u8]),
    ) -> DotUniforms {
        let uniforms = DotUniforms::new(frame, target);
        if let Some(buffer) = &self.dot_uniforms {
            write(buffer, bytes(&uniforms));
        }
        write(&self.dots, &packed_dots(frame));
        uniforms
    }

    fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        uniforms: &DotUniforms,
    ) {
        let mut pass = clear_pass(encoder, view);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        if self.dot_uniforms.is_none() {
            pass.set_immediates(0, bytes(uniforms));
        }
        pass.draw(0..3, 0..1);
    }
}

fn clear_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("hex hud"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}
