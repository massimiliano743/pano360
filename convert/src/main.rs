#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod core;

use core::*;
use eframe::egui;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, channel},
    },
};

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--cli" || a == "--help" || a == "-h") {
        std::process::exit(cli(&args));
    }
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([760.0, 720.0]).with_min_inner_size([620.0, 560.0]).with_drag_and_drop(true).with_title("Pano360 Convert"),
        ..Default::default()
    };
    let initial: Vec<PathBuf> = args.iter().filter(|a| !a.starts_with("--")).map(PathBuf::from).collect();
    eframe::run_native("Pano360 Convert", opts, Box::new(move |_| Ok(Box::new(App::new(initial)))))
}

// ------------------------------------------------------------------- CLI

fn cli(args: &[String]) -> i32 {
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut o = Options::default();
    let mut dry = false;
    let mut i = 0;
    let mut profile_set = false;
    while i < args.len() {
        let a = args[i].as_str();
        let mut val = || {
            i += 1;
            args.get(i).cloned().unwrap_or_default()
        };
        match a {
            "--cli" => {}
            "--profile" => {
                o.profile = match val().as_str() {
                    "h264" | "gtx900" | "maxwell" => Profile::H264Hw,
                    "hevc" | "modern" => Profile::HevcHw,
                    "4k" | "light" => Profile::Light4k,
                    x => {
                        eprintln!("profilo sconosciuto: {x} (h264, hevc, 4k)");
                        return 2;
                    }
                };
                profile_set = true;
            }
            "--keep-res" => o.priority = Priority::KeepResolution,
            "--encoder" => {
                o.encoder = match val().as_str() {
                    "cpu" | "software" => Encoder::Software,
                    "nvenc" => Encoder::Nvenc,
                    "videotoolbox" => Encoder::VideoToolbox,
                    "amf" => Encoder::Amf,
                    "qsv" => Encoder::Qsv,
                    x => {
                        eprintln!("encoder sconosciuto: {x}");
                        return 2;
                    }
                }
            }
            "--quality" => o.quality = val().parse().unwrap_or(4),
            "--speed" => o.speed = val().parse().unwrap_or(1),
            "--no-hwdec" => o.hw_decode = false,
            "--8bit" => o.keep_10bit = false,
            "--dry-run" => dry = true,
            "-o" | "--out" => output = Some(PathBuf::from(val())),
            "-h" | "--help" => {
                println!(
                    "Pano360 Convert (modalità riga di comando)\n\n  pano360-convert --cli [opzioni] ingresso.mp4\n\n  --profile h264|hevc|4k   limiti del decoder della GPU (default: rilevato)\n  --keep-res               mantiene la risoluzione, dimezza gli fps se serve\n  --encoder cpu|nvenc|videotoolbox|amf|qsv\n  --quality 1..5  --speed 0..2  --no-hwdec  --8bit\n  -o uscita.mp4  --dry-run (mostra solo il piano)"
                );
                return 0;
            }
            _ if !a.starts_with('-') => input = Some(PathBuf::from(a)),
            _ => {
                eprintln!("opzione sconosciuta: {a}");
                return 2;
            }
        }
        i += 1;
    }
    let Some(input) = input else {
        eprintln!("manca il file di ingresso (--help)");
        return 2;
    };
    let Some(tools) = find_tools() else {
        eprintln!("ffmpeg/ffprobe non trovati (installali o imposta FFMPEG_DIR)");
        return 3;
    };
    if !profile_set {
        if let Some(g) = detect_gpu() {
            let (p, why) = suggest_profile(&g);
            println!("GPU: {g}\nProfilo scelto: {} ({why})", p.label());
            o.profile = p;
        }
    }
    let pr = match probe(&tools, &input) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let plan = make_plan(&pr, &o.profile.limits(), o.priority, o.keep_10bit);
    println!("Ingresso: {}\nUscita:   {}", pr.describe(), plan.describe());
    for n in &plan.notes {
        println!("  - {n}");
    }
    if plan.already_ok {
        println!("Il file è già adatto al decoder: non serve convertirlo.");
        return 0;
    }
    let out = output.unwrap_or_else(|| default_output(&input, None, &plan));
    if dry {
        println!("Uscita: {}", out.display());
        println!("ffmpeg {}", build_args(&pr, &plan, &o, o.encoder, o.hw_decode, &out).join(" "));
        return 0;
    }
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let (t2, p2, pl2, o2, out2, c2) = (tools.clone(), pr.clone(), plan.clone(), o.clone(), out.clone(), cancel.clone());
    let h = std::thread::spawn(move || convert(&t2, &p2, &pl2, &o2, &out2, &tx, &c2));
    let mut last = -1.0;
    for ev in rx {
        match ev {
            Event::Progress { frac, speed, eta } => {
                if frac - last >= 0.01 {
                    last = frac;
                    eprint!("\r{:5.1}%  {:.2}x  ETA {}   ", frac * 100.0, speed, eta.map(|e| fmt_dur(e.as_secs_f64())).unwrap_or("?".into()));
                }
            }
            Event::Log(l) => eprintln!("\n{l}"),
            Event::Done(_) => {}
        }
    }
    match h.join().unwrap() {
        Ok(p) => {
            let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            println!("\nFatto: {} ({:.2} GiB)", p.display(), sz as f64 / 1073741824.0);
            0
        }
        Err(e) => {
            eprintln!("\nErrore: {e}");
            1
        }
    }
}

// ------------------------------------------------------------------- GUI

struct Item {
    probe: Option<Probe>,
    path: PathBuf,
    err: Option<String>,
    status: Status,
}

#[derive(Clone, PartialEq)]
enum Status {
    Waiting,
    Running,
    Done(PathBuf),
    Skipped,
    Failed(String),
}

struct Job {
    rx: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    index: usize,
    frac: f64,
    speed: f64,
    eta: String,
    handle: Option<std::thread::JoinHandle<Result<PathBuf, String>>>,
}

struct App {
    tools: Option<Tools>,
    gpu: Option<String>,
    gpu_note: String,
    items: Vec<Item>,
    sel: usize,
    opts: Options,
    encoders: Vec<Encoder>,
    out_dir: Option<PathBuf>,
    job: Option<Job>,
    log: Vec<String>,
    queue_running: bool,
}

impl App {
    fn new(initial: Vec<PathBuf>) -> Self {
        let tools = find_tools();
        let gpu = detect_gpu();
        let mut opts = Options::default();
        let mut gpu_note = String::new();
        if let Some(g) = &gpu {
            let (p, why) = suggest_profile(g);
            opts.profile = p;
            gpu_note = why.to_string();
        }
        let mut s = App { tools, gpu, gpu_note, items: vec![], sel: 0, opts, encoders: vec![Encoder::Software], out_dir: None, job: None, log: vec![], queue_running: false };
        s.refresh_encoders();
        s.add_files(initial);
        s
    }
    fn refresh_encoders(&mut self) {
        if let Some(t) = &self.tools {
            let c = self.opts.profile.limits().codec;
            self.encoders = available_encoders(t, c);
            if !self.encoders.contains(&self.opts.encoder) {
                self.opts.encoder = Encoder::Software;
            }
        }
    }
    fn add_files(&mut self, files: Vec<PathBuf>) {
        for f in files {
            if self.items.iter().any(|i| i.path == f) {
                continue;
            }
            let (probe_, err) = match &self.tools {
                Some(t) => match probe(t, &f) {
                    Ok(p) => (Some(p), None),
                    Err(e) => (None, Some(e.to_string())),
                },
                None => (None, Some("ffmpeg non trovato".into())),
            };
            self.items.push(Item { probe: probe_, path: f, err, status: Status::Waiting });
        }
    }
    fn start_next(&mut self) {
        let Some(tools) = self.tools.clone() else { return };
        let Some(idx) = self.items.iter().position(|i| i.status == Status::Waiting && i.probe.is_some()) else {
            self.queue_running = false;
            return;
        };
        let pr = self.items[idx].probe.clone().unwrap();
        let plan = make_plan(&pr, &self.opts.profile.limits(), self.opts.priority, self.opts.keep_10bit);
        if plan.already_ok {
            self.items[idx].status = Status::Skipped;
            self.log.push(format!("{}: già adatto, saltato", pr.path.display()));
            return self.start_next();
        }
        let out = default_output(&pr.path, self.out_dir.as_deref(), &plan);
        self.items[idx].status = Status::Running;
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (o, c2, out2) = (self.opts.clone(), cancel.clone(), out.clone());
        let handle = std::thread::spawn(move || convert(&tools, &pr, &plan, &o, &out2, &tx, &c2));
        self.job = Some(Job { rx, cancel, index: idx, frac: 0.0, speed: 0.0, eta: String::new(), handle: Some(handle) });
        self.log.push(format!("Avvio: {} → {}", self.items[idx].path.display(), out.display()));
    }
    fn poll(&mut self) {
        let mut finished = None;
        if let Some(j) = &mut self.job {
            while let Ok(ev) = j.rx.try_recv() {
                match ev {
                    Event::Progress { frac, speed, eta } => {
                        j.frac = frac;
                        j.speed = speed;
                        j.eta = eta.map(|e| fmt_dur(e.as_secs_f64())).unwrap_or_default();
                    }
                    Event::Log(l) => {
                        self.log.push(l);
                        if self.log.len() > 300 {
                            self.log.remove(0);
                        }
                    }
                    Event::Done(_) => {}
                }
            }
            if j.handle.as_ref().is_some_and(|h| h.is_finished()) {
                finished = Some(j.index);
            }
        }
        if let Some(idx) = finished {
            let mut j = self.job.take().unwrap();
            let r = j.handle.take().unwrap().join().unwrap_or_else(|_| Err("errore interno".into()));
            self.items[idx].status = match r {
                Ok(p) => Status::Done(p),
                Err(e) => Status::Failed(e),
            };
            if self.queue_running && !matches!(self.items[idx].status, Status::Failed(ref e) if e == "annullato") {
                self.start_next();
            } else {
                self.queue_running = false;
            }
        }
    }
}

fn gib(b: u64) -> String {
    format!("{:.2} GiB", b as f64 / 1073741824.0)
}

impl eframe::App for App {
    fn ui(&mut self, root: &mut egui::Ui, _f: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        let ctx = &ctx;
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| Some(f.path().to_path_buf())).collect());
        if !dropped.is_empty() {
            self.add_files(dropped);
        }
        self.poll();
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        let busy = self.job.is_some();

        egui::CentralPanel::default().show(root, |ui| {
            ui.heading("Pano360 Convert");
            ui.label("Ricodifica i video 360° alla massima definizione che la tua scheda video decodifica in hardware, senza scatti.");
            ui.add_space(6.0);
            if self.tools.is_none() {
                ui.colored_label(egui::Color32::from_rgb(220, 80, 60), "ffmpeg non trovato. Installalo (Windows: metti ffmpeg.exe e ffprobe.exe accanto a questo programma; macOS: brew install ffmpeg).");
                return;
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                // --- scheda video
                ui.group(|ui| {
                    ui.strong("1. La tua scheda video");
                    ui.label(self.gpu.clone().unwrap_or_else(|| "non rilevata".into()));
                    let before = self.opts.profile;
                    egui::ComboBox::from_id_salt("prof").width(ui.available_width() - 8.0).selected_text(self.opts.profile.label()).show_ui(ui, |ui| {
                        for p in Profile::ALL {
                            ui.selectable_value(&mut self.opts.profile, p, p.label());
                        }
                    });
                    if before != self.opts.profile {
                        self.refresh_encoders();
                    }
                    if !self.gpu_note.is_empty() {
                        ui.weak(format!("Suggerito: {}", self.gpu_note));
                    }
                });
                ui.add_space(4.0);
                // --- file
                ui.group(|ui| {
                    ui.strong("2. Video da convertire");
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy, egui::Button::new("Aggiungi video…")).clicked() {
                            if let Some(fs) = rfd::FileDialog::new().add_filter("Video", &["mp4", "mov", "mkv", "m4v", "webm", "avi", "ts", "mts"]).pick_files() {
                                self.add_files(fs);
                            }
                        }
                        if ui.add_enabled(!busy && !self.items.is_empty(), egui::Button::new("Svuota")).clicked() {
                            self.items.clear();
                        }
                        ui.weak("oppure trascinali qui");
                    });
                    let mut remove = None;
                    for (n, it) in self.items.iter().enumerate() {
                        let name = it.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        ui.horizontal(|ui| {
                            if ui.selectable_label(self.sel == n, name).clicked() {
                                self.sel = n;
                            }
                            let (txt, col) = match &it.status {
                                Status::Waiting => ("in attesa".to_string(), egui::Color32::GRAY),
                                Status::Running => ("in corso…".into(), egui::Color32::from_rgb(90, 170, 250)),
                                Status::Done(_) => ("fatto".into(), egui::Color32::from_rgb(90, 200, 110)),
                                Status::Skipped => ("già adatto".into(), egui::Color32::from_rgb(90, 200, 110)),
                                Status::Failed(e) => (format!("errore: {e}"), egui::Color32::from_rgb(220, 80, 60)),
                            };
                            ui.colored_label(col, txt);
                            if !busy && ui.small_button("x").clicked() {
                                remove = Some(n);
                            }
                        });
                    }
                    if let Some(n) = remove {
                        self.items.remove(n);
                        self.sel = 0;
                    }
                    if let Some(it) = self.items.get(self.sel.min(self.items.len().saturating_sub(1))) {
                        ui.separator();
                        match (&it.probe, &it.err) {
                            (Some(p), _) => {
                                ui.label(format!("Origine: {} — {}", p.describe(), gib(p.size_bytes)));
                                let plan = make_plan(p, &self.opts.profile.limits(), self.opts.priority, self.opts.keep_10bit);
                                if plan.already_ok {
                                    ui.colored_label(egui::Color32::from_rgb(90, 200, 110), "Questo file è già adatto al decoder: non serve convertirlo.");
                                } else {
                                    ui.strong(format!("Risultato: {}", plan.describe()));
                                    for n in &plan.notes {
                                        ui.weak(format!("• {n}"));
                                    }
                                }
                            }
                            (_, Some(e)) => {
                                ui.colored_label(egui::Color32::from_rgb(220, 80, 60), e);
                            }
                            _ => {}
                        }
                    }
                });
                ui.add_space(4.0);
                // --- opzioni
                ui.group(|ui| {
                    ui.strong("3. Opzioni");
                    ui.horizontal(|ui| {
                        ui.label("Se serve scegliere:");
                        ui.radio_value(&mut self.opts.priority, Priority::KeepFps, "mantieni i fotogrammi/s");
                        ui.radio_value(&mut self.opts.priority, Priority::KeepResolution, "mantieni la risoluzione");
                    });
                    ui.horizontal(|ui| {
                        ui.label("Codifica con:");
                        egui::ComboBox::from_id_salt("enc").selected_text(self.opts.encoder.label()).show_ui(ui, |ui| {
                            for e in self.encoders.clone() {
                                ui.selectable_value(&mut self.opts.encoder, e, e.label());
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Qualità:");
                        ui.add(egui::Slider::new(&mut self.opts.quality, 1..=5).custom_formatter(|v, _| ["bassa", "media", "buona", "alta", "massima"][(v as usize).clamp(1, 5) - 1].to_string()));
                        if self.opts.encoder == Encoder::Software {
                            ui.label("Velocità:");
                            egui::ComboBox::from_id_salt("spd").selected_text(["veloce", "equilibrata", "lenta (più piccola)"][self.opts.speed as usize]).show_ui(ui, |ui| {
                                for (n, l) in ["veloce", "equilibrata", "lenta (più piccola)"].iter().enumerate() {
                                    ui.selectable_value(&mut self.opts.speed, n as u8, *l);
                                }
                            });
                        }
                    });
                    ui.checkbox(&mut self.opts.hw_decode, "Usa la GPU anche per leggere il file originale (più veloce)");
                    if self.opts.profile == Profile::HevcHw {
                        ui.checkbox(&mut self.opts.keep_10bit, "Mantieni 10 bit se l'originale li ha (HDR)");
                    }
                    ui.horizontal(|ui| {
                        ui.label("Cartella di uscita:");
                        ui.label(self.out_dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "accanto all'originale".into()));
                        if ui.button("Cambia…").clicked() {
                            if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                self.out_dir = Some(d);
                            }
                        }
                        if self.out_dir.is_some() && ui.button("Reimposta").clicked() {
                            self.out_dir = None;
                        }
                    });
                });
                ui.add_space(6.0);
                // --- esegui
                if let Some(j) = &self.job {
                    ui.add(egui::ProgressBar::new(j.frac as f32).show_percentage().text(format!("{:.1}%   {:.2}x   tempo rimasto {}", j.frac * 100.0, j.speed, j.eta)));
                    if ui.button("Annulla").clicked() {
                        j.cancel.store(true, Ordering::Relaxed);
                    }
                } else {
                    let can = self.items.iter().any(|i| i.status == Status::Waiting && i.probe.is_some());
                    if ui.add_enabled(can, egui::Button::new(egui::RichText::new("Converti").size(18.0)).min_size([160.0, 36.0].into())).clicked() {
                        self.queue_running = true;
                        self.start_next();
                    }
                }
                let done: Vec<PathBuf> = self.items.iter().filter_map(|i| if let Status::Done(p) = &i.status { Some(p.clone()) } else { None }).collect();
                for p in done {
                    ui.horizontal(|ui| {
                        ui.label(format!("→ {}", p.display()));
                        if ui.small_button("Mostra").clicked() {
                            reveal(&p);
                        }
                    });
                }
                ui.add_space(4.0);
                egui::CollapsingHeader::new("Dettagli").show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(140.0).stick_to_bottom(true).show(ui, |ui| {
                        for l in &self.log {
                            ui.monospace(l);
                        }
                    });
                });
            });
        });
    }
}

fn reveal(p: &std::path::Path) {
    let dir = p.parent().unwrap_or(p);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg("/select,").arg(p).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(p).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    let _ = dir;
}
