#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![allow(deprecated)]
//! Pano360 — lettore video 360° / VR180 per macOS e Windows.
//! Decodifica: libmpv (hardware). Proiezione e rendering: shader OpenGL propri.

mod gfx;
mod player;
mod settings;
mod sniff;
mod spatial;
mod ui;

use anyhow::{Result, anyhow};
use glow::HasContext;
use glutin::{
    config::{ConfigTemplateBuilder, GlConfig},
    context::{ContextApi, ContextAttributesBuilder, GlProfile, NotCurrentGlContext, PossiblyCurrentContext, Version},
    display::{Display, GetGlDisplay, GlDisplay},
    prelude::GlSurface,
    surface::{Surface, SwapInterval, WindowSurface},
};
use glutin_winit::{DisplayBuilder, GlWindow};
use libmpv2::render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType, mpv_render_update};
use raw_window_handle::HasWindowHandle;
use std::{
    ffi::CString,
    num::NonZeroU32,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{Fullscreen, Window},
};

use gfx::{DrawParams, Projection, Projector, Source, Stereo, StereoOut, View, ViewMode};
use player::{Ev, Player};
use settings::Settings;
use ui::{Action, UiState};

// Su portatili con doppia GPU chiede la scheda dedicata (NVIDIA Optimus / AMD PowerXpress).
#[cfg(windows)]
#[unsafe(no_mangle)]
pub static NvOptimusEnablement: u32 = 1;
#[cfg(windows)]
#[unsafe(no_mangle)]
pub static AmdPowerXpressRequestHighPerformance: u32 = 1;

#[derive(Debug)]
enum UserEvent {
    Wake,
}

#[derive(Default, Clone)]
struct Cli {
    inputs: Vec<String>,
    projection: Option<Projection>,
    stereo: Option<Stereo>,
    yaw: Option<f32>,
    pitch: Option<f32>,
    fov: Option<f32>,
    view: Option<ViewMode>,
    out: Option<StereoOut>,
    swap: bool,
    shot: Option<String>,
    shot_frames: u32,
    size: Option<(u32, u32)>,
    hwdec: Option<String>,
    ao: Option<String>,
    pause: bool,
    no_ui: bool,
    info: bool,
    fullscreen: bool,
    eye: i32,
    help: bool,
}

fn parse_cli() -> Cli {
    let mut c = Cli { shot_frames: 8, ..Default::default() };
    let mut a = std::env::args().skip(1);
    while let Some(x) = a.next() {
        let mut val = || a.next().unwrap_or_default();
        match x.as_str() {
            "-h" | "--help" => c.help = true,
            "--projection" => c.projection = Projection::from_name(&val()),
            "--stereo" => c.stereo = Stereo::from_name(&val()),
            "--yaw" => c.yaw = val().parse().ok(),
            "--pitch" => c.pitch = val().parse().ok(),
            "--fov" => c.fov = val().parse().ok(),
            "--view" => {
                c.view = match val().as_str() {
                    "planet" => Some(ViewMode::LittlePlanet),
                    "fisheye" => Some(ViewMode::Fisheye),
                    _ => Some(ViewMode::Rectilinear),
                }
            }
            "--out" => {
                c.out = match val().as_str() {
                    "anaglyph" => Some(StereoOut::Anaglyph),
                    "split" => Some(StereoOut::Split),
                    _ => Some(StereoOut::Single),
                }
            }
            "--eye" => c.eye = if val() == "r" { 1 } else { 0 },
            "--swap" => c.swap = true,
            "--shot" => c.shot = Some(val()),
            "--shot-frames" => c.shot_frames = val().parse().unwrap_or(8),
            "--ao" => c.ao = Some(val()),
            "--size" => {
                let v = val();
                if let Some((w, h)) = v.split_once('x') {
                    c.size = w.parse().ok().zip(h.parse().ok());
                }
            }
            "--hwdec" => c.hwdec = Some(val()),
            "--pause" => c.pause = true,
            "--no-ui" => c.no_ui = true,
            "--info" => c.info = true,
            "--fullscreen" => c.fullscreen = true,
            _ => c.inputs.push(x),
        }
    }
    c
}

const HELP: &str = "Pano360 — lettore video 360°\n\n\
USO: pano360 [opzioni] [file|URL ...]\n\n\
  --projection equirect|vr180|cube|eac|fisheye|flat\n\
  --stereo mono|tb|sbs      --swap\n\
  --yaw GRADI --pitch GRADI --fov GRADI\n\
  --view normal|planet|fisheye\n\
  --out single|anaglyph|split\n\
  --hwdec videotoolbox|nvdec|d3d11va|auto-safe|no\n\
  --fullscreen\n\
  --shot out.png [--shot-frames N] [--size LxA] [--pause] [--no-ui]   (salva uno screenshot ed esce)\n";

struct Gfx {
    // l'ordine dei campi e' l'ordine di rilascio: prima le risorse GL, poi contesto e finestra
    render: RenderContext<'static>,
    painter: egui_glow::Painter,
    projector: Projector,
    egui_state: egui_winit::State,
    egui_ctx: egui::Context,
    gl: Arc<glow::Context>,
    surface: Surface<WindowSurface>,
    ctx: PossiblyCurrentContext,
    #[allow(dead_code)]
    display: Display,
    window: Window,
}

struct App {
    cli: Cli,
    proxy: EventLoopProxy<UserEvent>,
    mpv_update: Arc<AtomicBool>,
    g: Option<Gfx>,
    settings: Settings,
    player: Player,
    spatial: spatial::Spatial,
    playlist: Vec<String>,
    idx: usize,
    source: Source,
    source_why: &'static str,
    ambisonic_meta: bool,
    pending_detect: bool,
    view: View,
    out_mode: StereoOut,
    eye: i32,
    ui: UiState,
    mods: ModifiersState,
    // mouse
    cursor: (f64, f64),
    press_pos: Option<(f64, f64)>,
    press_time: Instant,
    drag_last: Option<(f64, f64, Instant)>,
    // timing
    last_frame: Instant,
    next_tick: Instant,
    last_save: Instant,
    force_render: bool,
    frames_rendered: u32,
    cursor_hidden: bool,
    was_eof: bool,
    shot_done: bool,
    last_poll: Instant,
    egui_wake: Option<Instant>,
    redraws: u32,
    last_title: String,
}

impl App {
    fn new(cli: Cli, proxy: EventLoopProxy<UserEvent>) -> Result<App> {
        let mut settings = Settings::load();
        if let Some(h) = &cli.hwdec {
            settings.hwdec = h.clone();
        }
        let player = Player::new(&settings)?;
        if cli.pause {
            let _ = player.mpv.set_property("pause", true);
        }
        if let Some(ao) = &cli.ao {
            let _ = player.mpv.set_property("ao", ao.as_str());
        }
        let mut view = View::default();
        view.fov = settings.default_fov;
        let mut ui = UiState::default();
        ui.show_info = cli.info;
        Ok(App {
            proxy,
            mpv_update: Arc::new(AtomicBool::new(true)),
            g: None,
            player,
            spatial: Default::default(),
            playlist: vec![],
            idx: 0,
            source: Source::default(),
            source_why: "",
            ambisonic_meta: false,
            pending_detect: false,
            view,
            out_mode: cli.out.unwrap_or(StereoOut::Single),
            eye: cli.eye,
            ui,
            mods: ModifiersState::empty(),
            cursor: (0.0, 0.0),
            press_pos: None,
            press_time: Instant::now(),
            drag_last: None,
            last_frame: Instant::now(),
            next_tick: Instant::now(),
            last_save: Instant::now(),
            force_render: true,
            frames_rendered: 0,
            cursor_hidden: false,
            was_eof: false,
            shot_done: false,
            last_poll: Instant::now() - Duration::from_secs(1),
            egui_wake: None,
            redraws: 0,
            last_title: String::new(),
            settings,
            cli,
        })
    }

    // ---------- gestione file ----------

    fn open_list(&mut self, items: Vec<String>) {
        if items.is_empty() {
            return;
        }
        self.playlist = items;
        self.idx = 0;
        self.play_current();
    }

    fn play_current(&mut self) {
        let Some(p) = self.playlist.get(self.idx).cloned() else { return };
        self.save_resume();
        let resume = self.settings.resume.get(&p).copied();
        self.player.load(&p, resume, self.cli.pause);
        self.settings.push_recent(&p);
        self.pending_detect = true;
        self.force_render = true;
        self.was_eof = false;
        self.spatial.sync(&self.player, false);
        if let Some(g) = &self.g {
            g.window.request_redraw();
        }
        self.ui.poke();
    }

    fn save_resume(&mut self) {
        let st = &self.player.state;
        if st.path.is_empty() {
            return;
        }
        if st.dur > 30.0 && st.pos > 5.0 && st.pos < st.dur - 10.0 {
            self.settings.resume.insert(st.path.clone(), st.pos);
        } else {
            self.settings.resume.remove(&st.path);
        }
    }

    fn dialog_open(&mut self) {
        let files = rfd::FileDialog::new()
            .set_title("Apri video 360°")
            .add_filter("Video", &["mp4", "mkv", "mov", "webm", "m4v", "avi", "ts", "mts", "insv", "360", "flv", "wmv", "mpg", "mpeg", "m3u8"])
            .add_filter("Tutti i file", &["*"])
            .pick_files();
        if let Some(f) = files {
            self.open_list(f.into_iter().map(|p| p.to_string_lossy().into_owned()).collect());
        }
    }

    fn dialog_sub(&mut self) {
        if let Some(f) = rfd::FileDialog::new()
            .add_filter("Sottotitoli", &["srt", "ass", "ssa", "vtt", "sub"])
            .pick_file()
        {
            self.player.load_sub(&f.to_string_lossy());
            self.player.refresh_tracks();
        }
    }

    /// Chiamato quando mpv conosce la risoluzione: rileva proiezione/stereo.
    fn detect_source(&mut self) {
        let st = &self.player.state;
        let det = sniff::detect(&st.path, st.vw, st.vh);
        self.source = det.src;
        self.source_why = det.why;
        self.ambisonic_meta = det.ambisonic;
        if let Some(p) = self.cli.projection {
            self.source.set_projection(p);
            self.source_why = "riga di comando";
        }
        if let Some(s) = self.cli.stereo {
            self.source.stereo = s;
        }
        if self.cli.swap {
            self.source.swap_eyes = true;
        }
        let keep_mode = self.view.mode;
        self.view.reset();
        self.view.mode = self.cli.view.unwrap_or(keep_mode);
        self.view.fov = self.cli.fov.unwrap_or(self.settings.default_fov);
        if let Some(y) = self.cli.yaw {
            self.view.yaw = y.to_radians();
        }
        if let Some(p) = self.cli.pitch {
            self.view.pitch = p.to_radians();
        }
        let msg = if self.source.is_spherical() {
            format!("{} · {} ({})", self.source.projection.label(), self.source.stereo.label(), self.source_why)
        } else {
            format!("Video piatto · {}", self.source.stereo.label())
        };
        self.ui.toast(msg);
        self.player.refresh_tracks();
    }

    // ---------- loop di servizio (senza GL) ----------

    fn pump(&mut self) {
        // le letture delle proprietà passano dal lock del core di mpv: non farle a ogni fotogramma
        if self.last_poll.elapsed() >= Duration::from_millis(60) {
            self.last_poll = Instant::now();
            self.player.poll();
        }
        for ev in self.player.drain_events() {
            match ev {
                Ev::FileLoaded => {
                    self.player.refresh_tracks();
                }
                Ev::Ended { error } => {
                    if error {
                        self.ui.toast("Errore: impossibile riprodurre il file");
                    }
                }
            }
        }
        if self.pending_detect && self.player.state.vw > 0 {
            self.pending_detect = false;
            self.detect_source();
            self.force_render = true;
        }
        if self.player.tracks_stale() && !self.player.state.idle && self.player.state.dur > 0.0 {
            self.player.refresh_tracks();
        }
        // audio ambisonico
        let want = self.settings.spatial_audio
            && self.player.state.audio_channels == 4
            && (self.ambisonic_meta || self.source.is_spherical())
            && !self.player.state.idle;
        self.spatial.sync(&self.player, want);
        self.player.state.spatial_active = self.spatial.active;

        // fine file -> prossimo
        let eof = self.player.state.eof && !self.player.state.loop_file;
        if eof && !self.was_eof && self.idx + 1 < self.playlist.len() {
            self.idx += 1;
            self.play_current();
        }
        self.was_eof = eof;

        if self.last_save.elapsed() > Duration::from_secs(10) {
            self.last_save = Instant::now();
            self.save_resume();
            self.settings.volume = self.player.state.volume;
            self.settings.save();
        }
        let title = if self.player.state.title.is_empty() {
            "Pano360".to_string()
        } else {
            format!("{} — Pano360", self.player.state.title)
        };
        if title != self.last_title {
            if let Some(g) = &self.g {
                g.window.set_title(&title);
            }
            self.last_title = title;
        }
        if self.ui.show_info {
            self.player.poll_info();
        }
    }

    // ---------- azioni ----------

    fn toggle_fullscreen(&mut self) {
        if let Some(g) = &self.g {
            let fs = g.window.fullscreen().is_some();
            g.window.set_fullscreen(if fs { None } else { Some(Fullscreen::Borderless(None)) });
        }
    }

    fn cycle_projection(&mut self) {
        let all = Projection::ALL;
        let i = all.iter().position(|p| *p == self.source.projection).unwrap_or(0);
        let np = all[(i + 1) % all.len()];
        self.source.set_projection(np);
        self.ui.toast(np.label());
    }

    fn apply(&mut self, a: Action, el: &ActiveEventLoop) {
        match a {
            Action::OpenDialog => self.dialog_open(),
            Action::OpenUrl(u) => self.open_list(vec![u]),
            Action::LoadSub => self.dialog_sub(),
            Action::TogglePause => self.player.toggle_pause(),
            Action::SeekAbs(s) => self.player.seek_abs(s),
            Action::SeekRel(s) => self.player.seek_rel(s),
            Action::Volume(v) => {
                self.player.set_volume(v);
                self.settings.volume = v;
            }
            Action::Mute => self.player.toggle_mute(),
            Action::Speed(s) => self.player.set_speed(s),
            Action::Loop => self.player.toggle_loop(),
            Action::Fullscreen => self.toggle_fullscreen(),
            Action::Audio(id) => {
                self.player.set_audio(id);
                self.player.refresh_tracks();
            }
            Action::Sub(id) => {
                self.player.set_sub(id);
                self.player.refresh_tracks();
            }
            Action::Projection(p) => self.source.set_projection(p),
            Action::Stereo(s) => self.source.stereo = s,
            Action::SwapEyes => self.source.swap_eyes = !self.source.swap_eyes,
            Action::StereoOut(o) => self.out_mode = o,
            Action::ViewMode(m) => {
                self.view.mode = m;
                self.view.clamp();
                if m == ViewMode::LittlePlanet {
                    self.view.pitch = -std::f32::consts::FRAC_PI_2;
                    self.view.fov = 220.0;
                } else if m == ViewMode::Fisheye {
                    self.view.fov = 180.0;
                } else {
                    self.view.pitch = 0.0;
                    self.view.fov = self.settings.default_fov;
                }
            }
            Action::Fov(f) => {
                self.view.fov = f;
                self.view.clamp();
            }
            Action::ResetView => self.view.reset(),
            Action::Next => {
                if self.idx + 1 < self.playlist.len() {
                    self.idx += 1;
                    self.play_current();
                }
            }
            Action::Prev => {
                if self.player.state.pos > 4.0 || self.idx == 0 {
                    self.player.seek_abs(0.0);
                } else {
                    self.idx -= 1;
                    self.play_current();
                }
            }
            Action::PlayIndex(i) => {
                self.idx = i.min(self.playlist.len().saturating_sub(1));
                self.play_current();
            }
            Action::SettingsChanged => self.settings.save(),
            Action::Quit => {
                self.save_resume();
                self.settings.save();
                el.exit();
            }
        }
        if let Some(g) = &self.g {
            g.window.request_redraw();
        }
    }

    fn on_key(&mut self, key: Key, repeat: bool, el: &ActiveEventLoop) {
        self.ui.poke();
        let cmd = self.mods.super_key() || self.mods.control_key();
        let shift = self.mods.shift_key();
        let step = 6f32.to_radians() * (self.view.fov / 90.0).clamp(0.3, 1.5);
        match key {
            Key::Named(NamedKey::Space) if !repeat => self.apply(Action::TogglePause, el),
            Key::Named(NamedKey::ArrowLeft) => self.apply(Action::SeekRel(if shift { -30.0 } else { -5.0 }), el),
            Key::Named(NamedKey::ArrowRight) => self.apply(Action::SeekRel(if shift { 30.0 } else { 5.0 }), el),
            Key::Named(NamedKey::ArrowUp) => {
                let v = (self.player.state.volume + 5.0).min(130.0);
                self.apply(Action::Volume(v), el);
                self.ui.toast(format!("Volume {v:.0}%"));
            }
            Key::Named(NamedKey::ArrowDown) => {
                let v = (self.player.state.volume - 5.0).max(0.0);
                self.apply(Action::Volume(v), el);
                self.ui.toast(format!("Volume {v:.0}%"));
            }
            Key::Named(NamedKey::Escape) => {
                if let Some(g) = &self.g {
                    if g.window.fullscreen().is_some() {
                        g.window.set_fullscreen(None);
                    }
                }
            }
            Key::Named(NamedKey::PageUp) => self.apply(Action::Prev, el),
            Key::Named(NamedKey::PageDown) => self.apply(Action::Next, el),
            Key::Character(c) => {
                let c = c.to_lowercase();
                match c.as_str() {
                    "o" => self.apply(Action::OpenDialog, el),
                    "v" if cmd => {
                        if let Some(g) = self.g.as_mut() {
                            if let Some(t) = g.egui_state.clipboard_text() {
                                let t = t.trim().to_string();
                                if !t.is_empty() && !self.ui.show_url {
                                    self.apply(Action::OpenUrl(t), el);
                                }
                            }
                        }
                    }
                    "q" if cmd => self.apply(Action::Quit, el),
                    "f" if !cmd && !repeat => self.apply(Action::Fullscreen, el),
                    "m" if !repeat => self.apply(Action::Mute, el),
                    "l" if !repeat => self.apply(Action::Loop, el),
                    "i" if !repeat && !cmd => self.ui.show_info = !self.ui.show_info,
                    "h" | "?" if !repeat => self.ui.show_help = !self.ui.show_help,
                    "t" if !repeat => self.apply(Action::LoadSub, el),
                    "n" if !repeat => self.apply(Action::Next, el),
                    "b" if !repeat => self.apply(Action::Prev, el),
                    "r" if !repeat => self.apply(Action::ResetView, el),
                    "x" if !repeat => self.apply(Action::SwapEyes, el),
                    "p" if !repeat => self.cycle_projection(),
                    "3" if !repeat => {
                        let all = Stereo::ALL;
                        let i = all.iter().position(|s| *s == self.source.stereo).unwrap_or(0);
                        self.source.stereo = all[(i + 1) % all.len()];
                        let l = self.source.stereo.label();
                        self.ui.toast(l);
                    }
                    "g" if !repeat => {
                        let all = StereoOut::ALL;
                        let i = all.iter().position(|s| *s == self.out_mode).unwrap_or(0);
                        self.out_mode = all[(i + 1) % all.len()];
                        let l = self.out_mode.label();
                        self.ui.toast(l);
                    }
                    "v" if !repeat => {
                        let all = ViewMode::ALL;
                        let i = all.iter().position(|s| *s == self.view.mode).unwrap_or(0);
                        self.apply(Action::ViewMode(all[(i + 1) % all.len()]), el);
                    }
                    "[" => {
                        let s = (self.player.state.speed - 0.25).max(0.25);
                        self.apply(Action::Speed(s), el);
                        self.ui.toast(format!("Velocità {s:.2}x"));
                    }
                    "]" => {
                        let s = (self.player.state.speed + 0.25).min(4.0);
                        self.apply(Action::Speed(s), el);
                        self.ui.toast(format!("Velocità {s:.2}x"));
                    }
                    "," => self.player.frame_step(true),
                    "." => self.player.frame_step(false),
                    "a" => {
                        self.view.yaw -= step;
                        self.view.clamp();
                    }
                    "d" => {
                        self.view.yaw += step;
                        self.view.clamp();
                    }
                    "w" => {
                        self.view.pitch += step;
                        self.view.clamp();
                    }
                    "s" if !cmd => {
                        self.view.pitch -= step;
                        self.view.clamp();
                    }
                    "+" | "=" => {
                        self.view.fov -= 5.0;
                        self.view.clamp();
                    }
                    "-" => {
                        self.view.fov += 5.0;
                        self.view.clamp();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // ---------- inizializzazione GL ----------

    fn init_gfx(&mut self, el: &ActiveEventLoop) -> Result<()> {
        let (w, h) = self.cli.size.unwrap_or((1600, 900));
        let attrs = Window::default_attributes()
            .with_title("Pano360")
            .with_inner_size(LogicalSize::new(w as f64, h as f64))
            .with_min_inner_size(LogicalSize::new(480.0, 270.0))
            .with_fullscreen(if self.cli.fullscreen { Some(Fullscreen::Borderless(None)) } else { None });
        let template = ConfigTemplateBuilder::new().with_alpha_size(0).with_depth_size(0).with_stencil_size(0);
        let (window, gl_config) = DisplayBuilder::new()
            .with_window_attributes(Some(attrs))
            .build(el, template, |configs| {
                // niente MSAA: non serve e costa banda; preferisci hardware accelerato
                configs
                    .reduce(|a, b| {
                        if (b.num_samples(), !b.hardware_accelerated() as u8) < (a.num_samples(), !a.hardware_accelerated() as u8) {
                            b
                        } else {
                            a
                        }
                    })
                    .unwrap()
            })
            .map_err(|e| anyhow!("{e}"))?;
        let window = window.ok_or_else(|| anyhow!("finestra non creata"))?;
        let raw = window.window_handle()?.as_raw();
        let display = gl_config.display();
        let ctx_attrs = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
            .with_profile(GlProfile::Core)
            .build(Some(raw));
        let not_current = unsafe { display.create_context(&gl_config, &ctx_attrs) }
            .map_err(|e| anyhow!("contesto OpenGL 3.3 non disponibile: {e}"))?;
        let surf_attrs = window.build_surface_attributes(Default::default()).map_err(|e| anyhow!("{e}"))?;
        let surface = unsafe { display.create_window_surface(&gl_config, &surf_attrs) }?;
        let ctx = not_current.make_current(&surface)?;
        let _ = surface.set_swap_interval(&ctx, SwapInterval::Wait(NonZeroU32::new(1).unwrap()));

        #[cfg(unix)]
        unsafe {
            // mpv richiede LC_NUMERIC=C; alcune librerie X11/GTK lo cambiano
            libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
        }

        let gl = Arc::new(unsafe { glow::Context::from_loader_function_cstr(|s| display.get_proc_address(s)) });
        let projector = Projector::new(gl.clone())?;

        let mut render = self
            .player
            .mpv
            .create_render_context([
                RenderParam::ApiType(RenderParamApiType::OpenGl),
                RenderParam::InitParams(OpenGLInitParams {
                    get_proc_address: |d: &Display, name: &str| {
                        let c = CString::new(name).unwrap();
                        d.get_proc_address(&c) as *mut std::ffi::c_void
                    },
                    ctx: display.clone(),
                }),
            ])
            .map_err(|e| anyhow!("render context mpv: {e}"))?;
        let flag = self.mpv_update.clone();
        let proxy = self.proxy.clone();
        render.set_update_callback(move || {
            flag.store(true, Ordering::Release);
            let _ = proxy.send_event(UserEvent::Wake);
        });

        let egui_ctx = egui::Context::default();
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(projector.max_tex as usize),
        );
        let painter = egui_glow::Painter::new(gl.clone(), "", None, false).map_err(|e| anyhow!("{e}"))?;

        self.g = Some(Gfx { render, painter, projector, egui_state, egui_ctx, gl, surface, ctx, display, window });
        Ok(())
    }

    // ---------- disegno ----------

    fn redraw(&mut self, el: &ActiveEventLoop) {
        self.pump();
        self.redraws += 1;
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;

        let Some(g) = self.g.as_mut() else { return };
        let size = g.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        g.surface.resize(&g.ctx, NonZeroU32::new(size.width).unwrap(), NonZeroU32::new(size.height).unwrap());

        // 1. nuovo fotogramma da mpv nella texture video
        let mut new_frame = self.force_render;
        if self.mpv_update.swap(false, Ordering::AcqRel) {
            if let Ok(flags) = g.render.update() {
                if flags & mpv_render_update::Frame != 0 {
                    new_frame = true;
                }
            }
        }
        let st = &self.player.state;
        if st.vw > 0 && st.vh > 0 && !st.idle {
            let (tw, th, created) = g.projector.ensure_target(st.vw as i32, st.vh as i32);
            if new_frame || created {
                let fbo = g.projector.target.as_ref().unwrap().fbo;
                let fbo_id = unsafe { std::mem::transmute_copy::<glow::Framebuffer, u32>(&fbo) } as i32;
                if g.render.render::<Display>(fbo_id, tw, th, true).is_ok() {
                    g.projector.frame_updated();
                    self.frames_rendered += 1;
                }
                self.force_render = false;
            }
        } else if st.idle {
            g.projector.free_target();
            self.frames_rendered = 0;
        }

        // 2. vista
        if self.settings.inertia == false {
            self.view.vel_yaw = 0.0;
            self.view.vel_pitch = 0.0;
        }
        let moving = self.view.step(dt);
        self.spatial.update(&self.player, self.view.yaw, self.view.pitch, self.settings.head_tracked_audio);

        // 3. proiezione
        unsafe {
            g.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            g.gl.viewport(0, 0, size.width as i32, size.height as i32);
            g.gl.clear_color(0.0, 0.0, 0.0, 1.0);
            g.gl.clear(glow::COLOR_BUFFER_BIT);
        }
        g.projector.draw(&DrawParams {
            src: &self.source,
            view: &self.view,
            out: self.out_mode,
            eye: self.eye,
            win: [size.width, size.height],
        });

        // 4. interfaccia
        let mut acts = vec![];
        let mut repaint_after = Duration::MAX;
        if !self.cli.no_ui {
            let raw = g.egui_state.take_egui_input(&g.window);
            let out = g.egui_ctx.run_ui(raw, |ctx| {
                acts = ui::draw(
                    ctx,
                    &mut self.ui,
                    &self.player.state,
                    &self.player.tracks,
                    &self.source,
                    &self.view,
                    self.out_mode,
                    &mut self.settings,
                    &self.playlist,
                    self.idx,
                    self.source_why,
                );
            });
            g.egui_state.handle_platform_output(&g.window, out.platform_output);
            let prims = g.egui_ctx.tessellate(out.shapes, out.pixels_per_point);
            let mut tex = out.textures_delta;
            g.painter.paint_and_update_textures([size.width, size.height], out.pixels_per_point, &prims, &mut tex);
            if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT) {
                repaint_after = v.repaint_delay;
            }
        }

        // screenshot di prova
        if let Some(path) = self.cli.shot.clone() {
            if !self.shot_done && self.frames_rendered >= 1 && self.redraws >= self.cli.shot_frames && st_ready(&self.player) {
                let (w, h) = (size.width as usize, size.height as usize);
                let mut buf = vec![0u8; w * h * 4];
                unsafe {
                    g.gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut buf)));
                }
                if let Err(e) = save_png(&path, &buf, w, h) {
                    eprintln!("screenshot: {e}");
                }
                self.shot_done = true;
                el.exit();
                return;
            }
        }

        let _ = g.surface.swap_buffers(&g.ctx);
        g.render.report_swap();

        // cursore nascosto a UI spenta durante la riproduzione
        let hide = !self.cli.no_ui
            && !ui::bar_visible(&self.ui, &g.egui_ctx, &self.player.state)
            && !self.player.state.paused
            && !self.view.dragging;
        if hide != self.cursor_hidden {
            g.window.set_cursor_visible(!hide);
            self.cursor_hidden = hide;
        }

        let want_more = moving || repaint_after.is_zero() || self.cli.shot.is_some();
        if !repaint_after.is_zero() && repaint_after < Duration::from_secs(10) {
            // egui chiede un ridisegno futuro (animazioni, toast): sveglia programmata, non un ciclo continuo
            self.egui_wake = Some(Instant::now() + repaint_after);
        }
        if want_more {
            g.window.request_redraw();
        }
        for a in acts {
            self.apply(a, el);
        }
    }
}

fn st_ready(p: &Player) -> bool {
    p.state.vw > 0 && p.state.dur >= 0.0
}

fn save_png(path: &str, rgba: &[u8], w: usize, h: usize) -> Result<()> {
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header()?;
    // OpenGL e' dal basso: inverti le righe
    let mut flipped = Vec::with_capacity(rgba.len());
    for row in (0..h).rev() {
        flipped.extend_from_slice(&rgba[row * w * 4..(row + 1) * w * 4]);
    }
    wr.write_image_data(&flipped)?;
    Ok(())
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.g.is_some() {
            return;
        }
        if let Err(e) = self.init_gfx(el) {
            eprintln!("Errore di inizializzazione grafica: {e:#}");
            el.exit();
            return;
        }
        let inputs = std::mem::take(&mut self.cli.inputs);
        if !inputs.is_empty() {
            self.open_list(inputs);
        }
        if let Some(g) = &self.g {
            g.window.request_redraw();
        }
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, _e: UserEvent) {
        if let Some(g) = &self.g {
            g.window.request_redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: winit::window::WindowId, ev: WindowEvent) {
        // egui prima
        let mut consumed = false;
        // RedrawRequested non va passato a egui: risponderebbe repaint=true e creerebbe un ciclo infinito
        if let (Some(g), false) = (self.g.as_mut(), matches!(ev, WindowEvent::RedrawRequested)) {
            let r = g.egui_state.on_window_event(&g.window, &ev);
            consumed = r.consumed;
            if r.repaint {
                g.window.request_redraw();
            }
        }
        let over_ui = self.g.as_ref().is_some_and(|g| g.egui_ctx.is_pointer_over_egui() || g.egui_ctx.egui_wants_pointer_input());
        let kb_ui = self.g.as_ref().is_some_and(|g| g.egui_ctx.egui_wants_keyboard_input());

        match ev {
            WindowEvent::CloseRequested => self.apply(Action::Quit, el),
            WindowEvent::RedrawRequested => self.redraw(el),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(g) = &self.g {
                    g.window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::DroppedFile(p) => {
                let s = p.to_string_lossy().into_owned();
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
                if ["srt", "ass", "ssa", "vtt"].contains(&ext.as_str()) && !self.player.state.idle {
                    self.player.load_sub(&s);
                    self.player.refresh_tracks();
                } else if Path::new(&s).is_file() {
                    self.open_list(vec![s]);
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if !kb_ui || !consumed {
                    self.on_key(event.logical_key, event.repeat, el);
                } else if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                    self.ui.show_url = false;
                    self.ui.show_settings = false;
                    self.ui.show_help = false;
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.ui.poke();
                let prev = self.cursor;
                self.cursor = (position.x, position.y);
                if self.view.dragging {
                    let h = self.g.as_ref().map(|g| g.window.inner_size().height as f32).unwrap_or(1080.0);
                    let (dx, dy) = ((self.cursor.0 - prev.0) as f32, (self.cursor.1 - prev.1) as f32);
                    let inv = self.settings.invert_drag;
                    self.view.drag(dx, dy, h, inv);
                    let now = Instant::now();
                    self.drag_last = Some((self.cursor.0, self.cursor.1, now));
                }
                if let Some(g) = &self.g {
                    g.window.request_redraw();
                }
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                self.ui.poke();
                match state {
                    ElementState::Pressed if !over_ui => {
                        self.view.dragging = true;
                        self.view.vel_yaw = 0.0;
                        self.view.vel_pitch = 0.0;
                        self.press_pos = Some(self.cursor);
                        self.press_time = Instant::now();
                        self.drag_last = None;
                    }
                    ElementState::Released => {
                        if self.view.dragging {
                            self.view.dragging = false;
                            if let Some(p) = self.press_pos.take() {
                                let moved = ((self.cursor.0 - p.0).powi(2) + (self.cursor.1 - p.1).powi(2)).sqrt();
                                if moved < 4.0 && self.press_time.elapsed() < Duration::from_millis(350) {
                                    self.view.vel_yaw = 0.0;
                                    self.view.vel_pitch = 0.0;
                                    self.apply(Action::TogglePause, el);
                                }
                            }
                            if let Some((_, _, t)) = self.drag_last {
                                // fermo prima di rilasciare: niente inerzia
                                if t.elapsed() > Duration::from_millis(80) {
                                    self.view.vel_yaw = 0.0;
                                    self.view.vel_pitch = 0.0;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, phase, .. } if !over_ui => {
                self.ui.poke();
                let _ = phase;
                match delta {
                    MouseScrollDelta::LineDelta(_, y) => {
                        self.view.fov -= y * 5.0;
                        self.view.clamp();
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        // trackpad: due dita = sposta la vista
                        let h = self.g.as_ref().map(|g| g.window.inner_size().height as f32).unwrap_or(1080.0);
                        let inv = !self.settings.invert_drag;
                        self.view.drag(p.x as f32, p.y as f32, h, inv);
                    }
                }
                if let Some(g) = &self.g {
                    g.window.request_redraw();
                }
            }
            WindowEvent::PinchGesture { delta, phase, .. } => {
                if phase != TouchPhase::Cancelled {
                    self.view.fov *= 1.0 - delta as f32;
                    self.view.clamp();
                    if let Some(g) = &self.g {
                        g.window.request_redraw();
                    }
                }
            }
            WindowEvent::DoubleTapGesture { .. } => self.toggle_fullscreen(),
            _ => {}
        }
        let _ = (consumed, over_ui);
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        if now >= self.next_tick {
            let playing = !self.player.state.paused && !self.player.state.idle;
            self.next_tick = now + Duration::from_millis(if playing { 100 } else { 250 });
            self.pump();
            if let Some(g) = &self.g {
                let vis = self.g.as_ref().is_some_and(|g| ui::bar_visible(&self.ui, &g.egui_ctx, &self.player.state));
                if (playing && vis && !self.cli.no_ui) || self.ui.toast.is_some() || (self.ui.show_info && playing) {
                    g.window.request_redraw();
                }
            }
        }
        let mut wake = self.next_tick;
        if let Some(t) = self.egui_wake {
            if now >= t {
                self.egui_wake = None;
                if let Some(g) = &self.g {
                    g.window.request_redraw();
                }
            } else {
                wake = wake.min(t);
            }
        }
        el.set_control_flow(ControlFlow::WaitUntil(wake));
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.save_resume();
        self.settings.volume = self.player.state.volume;
        self.settings.save();
        self.player.stop();
        if let Some(g) = self.g.as_mut() {
            g.projector.free_target();
            g.painter.destroy();
        }
    }
}

fn main() -> Result<()> {
    let cli = parse_cli();
    if cli.help {
        print!("{HELP}");
        return Ok(());
    }
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    let mut app = App::new(cli, proxy)?;
    event_loop.run_app(&mut app)?;
    Ok(())
}
