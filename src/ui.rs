//! Interfaccia a comparsa (egui) disegnata sopra il video.

use crate::gfx::{Projection, Source, Stereo, StereoOut, View, ViewMode};
use crate::player::{State, Track};
use crate::settings::Settings;
use egui::{Align2, Color32, Context, RichText};
use std::time::{Duration, Instant};

pub struct UiState {
    pub last_activity: Instant,
    pub show_info: bool,
    pub show_help: bool,
    pub show_settings: bool,
    pub seeking: Option<f64>,
    pub toast: Option<(String, Instant)>,
    pub url_text: String,
    pub show_url: bool,
}

impl Default for UiState {
    fn default() -> Self {
        UiState {
            last_activity: Instant::now(),
            show_info: false,
            show_help: false,
            show_settings: false,
            seeking: None,
            toast: None,
            url_text: String::new(),
            show_url: false,
        }
    }
}

impl UiState {
    pub fn poke(&mut self) {
        self.last_activity = Instant::now();
    }
    pub fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now()));
    }
}

#[derive(Debug, Clone)]
pub enum Action {
    OpenDialog,
    OpenUrl(String),
    LoadSub,
    TogglePause,
    SeekAbs(f64),
    SeekRel(f64),
    Volume(f64),
    Mute,
    Speed(f64),
    Loop,
    Fullscreen,
    Audio(i64),
    Sub(Option<i64>),
    Projection(Projection),
    Stereo(Stereo),
    SwapEyes,
    StereoOut(StereoOut),
    ViewMode(ViewMode),
    Fov(f32),
    ResetView,
    Next,
    Prev,
    PlayIndex(usize),
    SettingsChanged,
    Quit,
}

pub fn fmt_time(s: f64) -> String {
    let s = s.max(0.0) as u64;
    let (h, m, sec) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m:02}:{sec:02}") }
}

/// Barra visibile?
pub fn bar_visible(ui: &UiState, ctx: &Context, ps: &State) -> bool {
    ui.last_activity.elapsed() < Duration::from_millis(2800)
        || ps.paused
        || ps.idle
        || ui.seeking.is_some()
        || ui.show_url
        || ui.show_settings
        || egui::Popup::is_any_open(ctx)
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    ctx: &Context,
    ui_state: &mut UiState,
    ps: &State,
    tracks: &[Track],
    src: &Source,
    view: &View,
    out: StereoOut,
    settings: &mut Settings,
    playlist: &[String],
    idx: usize,
    source_why: &str,
) -> Vec<Action> {
    let mut acts = vec![];
    let screen = ctx.content_rect();
    let visible = bar_visible(ui_state, ctx, ps);

    // Sottotitoli (testo) in coordinate schermo
    if !ps.sub_text.is_empty() {
        egui::Area::new(egui::Id::new("subs"))
            .anchor(Align2::CENTER_BOTTOM, [0.0, if visible { -96.0 } else { -40.0 }])
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_black_alpha(140))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.label(RichText::new(ps.sub_text.trim()).size(26.0).color(Color32::WHITE));
                    });
            });
    }

    // Schermata iniziale
    if ps.idle && ps.path.is_empty() {
        egui::Area::new(egui::Id::new("hint"))
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .interactable(false)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Pano360").size(42.0).strong().color(Color32::WHITE));
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Trascina qui un video 360°, oppure premi  O  (Ctrl/Cmd+O)\nIncolla un link con  Ctrl/Cmd+V   ·   H per la guida")
                            .size(16.0)
                            .color(Color32::from_gray(190)),
                    );
                });
            });
    }

    // Toast
    if let Some((msg, t)) = &ui_state.toast {
        if t.elapsed() < Duration::from_millis(2200) {
            egui::Area::new(egui::Id::new("toast"))
                .anchor(Align2::CENTER_TOP, [0.0, 24.0])
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(Color32::from_black_alpha(190))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(14, 8))
                        .show(ui, |ui| {
                            ui.label(RichText::new(msg).size(16.0).color(Color32::WHITE));
                        });
                });
            ctx.request_repaint_after(Duration::from_millis(300));
        } else {
            ui_state.toast = None;
        }
    }

    if ps.buffering {
        egui::Area::new(egui::Id::new("buffering"))
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .interactable(false)
            .show(ctx, |ui| {
                ui.spinner();
            });
    }

    // Pannello info (decodifica)
    if ui_state.show_info {
        egui::Area::new(egui::Id::new("info"))
            .anchor(Align2::LEFT_TOP, [12.0, 12.0])
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_black_alpha(170))
                    .corner_radius(8.0)
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        let l = |ui: &mut egui::Ui, s: String| {
                            ui.add(egui::Label::new(RichText::new(s).monospace().size(13.0).color(Color32::from_gray(230))).extend());
                        };
                        l(ui, format!("Risoluzione   {}x{}  @ {:.2} fps", ps.vw, ps.vh, ps.fps));
                        l(ui, format!("Codec         {}  ({})", ps.codec, ps.pixfmt));
                        let hw = if ps.hwdec.is_empty() || ps.hwdec == "no" { "SOFTWARE (CPU)".to_string() } else { ps.hwdec.clone() };
                        l(ui, format!("Decodifica    {hw}"));
                        l(ui, format!("Colore        {} / {}", ps.primaries, ps.gamma));
                        l(ui, format!("Bitrate       {:.1} Mbit/s", ps.bitrate_kbps / 1000.0));
                        l(ui, format!("Frame persi   {} render, {} decoder", ps.dropped, ps.dec_dropped));
                        l(ui, format!("Cache         {:.1} s", ps.cache_s));
                        l(ui, format!("Proiezione    {} ({})", src.projection.label(), source_why));
                        l(ui, format!("Stereo        {}", src.stereo.label()));
                        l(ui, format!("Vista         yaw {:.0}°  pitch {:.0}°  fov {:.0}°", view.yaw.to_degrees(), view.pitch.to_degrees(), view.fov));
                        l(ui, format!("Audio         {} canali{}", ps.audio_channels, if ps.spatial_active { "  · ambisonico attivo" } else { "" }));
                    });
            });
    }

    if ui_state.show_help {
        egui::Window::new("Guida")
            .collapsible(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut ui_state.show_help)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(
                        "Trascina col mouse/trackpad   guarda intorno\n\
                         Rotella / pinch               zoom (fov)\n\
                         WASD                          guarda con la tastiera\n\
                         Spazio                        pausa\n\
                         ← →  /  Shift+← →             ±5 s / ±30 s\n\
                         ↑ ↓                           volume\n\
                         , .                           fotogramma indietro / avanti\n\
                         [ ]                           velocità -/+\n\
                         F · doppio clic               schermo intero\n\
                         P                             cambia proiezione\n\
                         3                             cambia stereo 3D\n\
                         X                             scambia occhi\n\
                         V                             vista normale / little planet / fisheye\n\
                         G                             uscita 3D (un occhio / anaglifo / split)\n\
                         R                             ripristina vista\n\
                         I                             info decodifica\n\
                         O · Ctrl/Cmd+O                apri file\n\
                         Ctrl/Cmd+V                    incolla URL\n\
                         N · B                         successivo / precedente\n\
                         L · M                         loop · muto\n\
                         T                             carica sottotitoli\n\
                         Esc                           esci da schermo intero",
                    )
                    .monospace()
                    .size(13.0),
                );
            });
    }

    if ui_state.show_url {
        let mut open = true;
        egui::Window::new("Apri URL")
            .collapsible(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Link diretto, HLS/DASH o pagina supportata da yt-dlp");
                let r = ui.add(egui::TextEdit::singleline(&mut ui_state.url_text).desired_width(460.0));
                r.request_focus();
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !ui_state.url_text.trim().is_empty() {
                    acts.push(Action::OpenUrl(ui_state.url_text.trim().to_string()));
                    ui_state.show_url = false;
                }
            });
        if !open {
            ui_state.show_url = false;
        }
    }

    if ui_state.show_settings {
        let mut open = true;
        let mut changed = false;
        egui::Window::new("Impostazioni")
            .collapsible(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Decodifica hardware (riavvio necessario)");
                changed |= ui.text_edit_singleline(&mut settings.hwdec).changed();
                ui.small("es. videotoolbox, nvdec, d3d11va, d3d11va-copy, auto-safe, no");
                ui.separator();
                changed |= ui.checkbox(&mut settings.invert_drag, "Inverti trascinamento").changed();
                changed |= ui.checkbox(&mut settings.inertia, "Inerzia della vista").changed();
                changed |= ui.checkbox(&mut settings.spatial_audio, "Audio ambisonico (4 canali) con rotazione").changed();
                changed |= ui
                    .checkbox(&mut settings.video_sync_display, "Sincronizza al display (riavvio)")
                    .changed();
                ui.horizontal(|ui| {
                    ui.label("FOV iniziale");
                    changed |= ui.add(egui::Slider::new(&mut settings.default_fov, 40.0..=120.0)).changed();
                });
                ui.horizontal(|ui| {
                    ui.label("Cache (MiB, riavvio)");
                    changed |= ui.add(egui::Slider::new(&mut settings.cache_mib, 128..=4096)).changed();
                });
            });
        if changed {
            acts.push(Action::SettingsChanged);
        }
        if !open {
            ui_state.show_settings = false;
        }
    }

    if !visible {
        return acts;
    }

    // Barra comandi
    egui::Area::new(egui::Id::new("bar"))
        .anchor(Align2::CENTER_BOTTOM, [0.0, -12.0])
        .show(ctx, |ui| {
            let w = (screen.width() - 32.0).clamp(320.0, 1200.0);
            egui::Frame::new()
                .fill(Color32::from_black_alpha(200))
                .corner_radius(12.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(w);
                    // Seek
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(fmt_time(ui_state.seeking.unwrap_or(ps.pos))).monospace());
                        let mut v = ui_state.seeking.unwrap_or(ps.pos);
                        ui.spacing_mut().slider_width = (w - 150.0).max(100.0);
                        let r = ui.add(egui::Slider::new(&mut v, 0.0..=ps.dur.max(0.1)).show_value(false).trailing_fill(true));
                        if r.dragged() || r.changed() {
                            ui_state.seeking = Some(v);
                        }
                        // seek al rilascio; un clic molto rapido puo' non produrre drag_stopped
                        if r.drag_stopped() || r.clicked() {
                            acts.push(Action::SeekAbs(v));
                            ui_state.seeking = None;
                        }
                        ui.label(RichText::new(fmt_time(ps.dur)).monospace());
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Apri…").clicked() {
                            acts.push(Action::OpenDialog);
                        }
                        if ui.button("URL").clicked() {
                            ui_state.show_url = true;
                        }
                        ui.separator();
                        if ui.button("Prec.").on_hover_text("Precedente (B)").clicked() {
                            acts.push(Action::Prev);
                        }
                        if ui.button(if ps.paused { "Play" } else { "Pausa" }).clicked() {
                            acts.push(Action::TogglePause);
                        }
                        if ui.button("Succ.").on_hover_text("Successivo (N)").clicked() {
                            acts.push(Action::Next);
                        }
                        ui.separator();
                        let mut vol = ps.volume;
                        ui.label(if ps.mute { "Muto" } else { "Vol" });
                        ui.spacing_mut().slider_width = 90.0;
                        if ui.add(egui::Slider::new(&mut vol, 0.0..=130.0).show_value(false)).changed() {
                            acts.push(Action::Volume(vol));
                        }
                        ui.separator();
                        ui.menu_button(format!("Velocità {:.2}x", ps.speed), |ui| {
                            for s in [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0] {
                                if ui.selectable_label((ps.speed - s).abs() < 0.01, format!("{s}x")).clicked() {
                                    acts.push(Action::Speed(s));
                                    ui.close();
                                }
                            }
                        });
                        ui.menu_button("Proiezione", |ui| {
                            for p in Projection::ALL {
                                if ui.selectable_label(src.projection == p, p.label()).clicked() {
                                    acts.push(Action::Projection(p));
                                    ui.close();
                                }
                            }
                        });
                        ui.menu_button("3D", |ui| {
                            for s in Stereo::ALL {
                                if ui.selectable_label(src.stereo == s, s.label()).clicked() {
                                    acts.push(Action::Stereo(s));
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if ui.selectable_label(src.swap_eyes, "Scambia occhi (X)").clicked() {
                                acts.push(Action::SwapEyes);
                                ui.close();
                            }
                            ui.separator();
                            for o in StereoOut::ALL {
                                if ui.selectable_label(out == o, o.label()).clicked() {
                                    acts.push(Action::StereoOut(o));
                                    ui.close();
                                }
                            }
                        });
                        ui.menu_button("Vista", |ui| {
                            for m in ViewMode::ALL {
                                if ui.selectable_label(view.mode == m, m.label()).clicked() {
                                    acts.push(Action::ViewMode(m));
                                    ui.close();
                                }
                            }
                            ui.separator();
                            let mut fov = view.fov;
                            if ui
                                .add(egui::Slider::new(&mut fov, 20.0..=view.mode.max_fov()).text("FOV"))
                                .changed()
                            {
                                acts.push(Action::Fov(fov));
                            }
                            if ui.button("Ripristina (R)").clicked() {
                                acts.push(Action::ResetView);
                                ui.close();
                            }
                        });
                        let aud: Vec<&Track> = tracks.iter().filter(|t| t.kind == "audio").collect();
                        let sub: Vec<&Track> = tracks.iter().filter(|t| t.kind == "sub").collect();
                        ui.menu_button("Audio / Sub", |ui| {
                            ui.label(RichText::new("Tracce audio").strong());
                            if aud.is_empty() {
                                ui.label("—");
                            }
                            for t in &aud {
                                if ui.selectable_label(t.selected, &t.label).clicked() {
                                    acts.push(Action::Audio(t.id));
                                    ui.close();
                                }
                            }
                            ui.separator();
                            ui.label(RichText::new("Sottotitoli").strong());
                            if ui.selectable_label(!sub.iter().any(|t| t.selected), "Nessuno").clicked() {
                                acts.push(Action::Sub(None));
                                ui.close();
                            }
                            for t in &sub {
                                if ui.selectable_label(t.selected, &t.label).clicked() {
                                    acts.push(Action::Sub(Some(t.id)));
                                    ui.close();
                                }
                            }
                            if ui.button("Carica da file… (T)").clicked() {
                                acts.push(Action::LoadSub);
                                ui.close();
                            }
                        });
                        if playlist.len() > 1 {
                            ui.menu_button(format!("Playlist {}/{}", idx + 1, playlist.len()), |ui| {
                                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                                    for (i, p) in playlist.iter().enumerate() {
                                        let name = p.rsplit(['/', '\\']).next().unwrap_or(p);
                                        if ui.selectable_label(i == idx, name).clicked() {
                                            acts.push(Action::PlayIndex(i));
                                            ui.close();
                                        }
                                    }
                                });
                            });
                        }
                        if !settings.recent.is_empty() {
                            ui.menu_button("Recenti", |ui| {
                                for p in settings.recent.clone() {
                                    let name = p.rsplit(['/', '\\']).next().unwrap_or(&p).to_string();
                                    if ui.button(name).on_hover_text(&p).clicked() {
                                        acts.push(Action::OpenUrl(p));
                                        ui.close();
                                    }
                                }
                            });
                        }
                        ui.separator();
                        if ui.selectable_label(ps.loop_file, "Loop").clicked() {
                            acts.push(Action::Loop);
                        }
                        if ui.button("Info").clicked() {
                            ui_state.show_info = !ui_state.show_info;
                        }
                        if ui.button("Opzioni").clicked() {
                            ui_state.show_settings = !ui_state.show_settings;
                        }
                        if ui.button("?").clicked() {
                            ui_state.show_help = !ui_state.show_help;
                        }
                        if ui.button("Schermo intero").on_hover_text("Schermo intero (F)").clicked() {
                            acts.push(Action::Fullscreen);
                        }
                    });
                    if !ps.title.is_empty() {
                        ui.label(RichText::new(&ps.title).small().color(Color32::from_gray(170)));
                    }
                });
        });
    acts
}
