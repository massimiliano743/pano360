//! Logica del convertitore: analisi del file (ffprobe), piano di conversione in base ai limiti
//! del decoder hardware, costruzione dei comandi ffmpeg ed esecuzione con progresso.

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::{Duration, Instant},
};

// ---------------------------------------------------------------- strumenti

#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

fn exe_name(n: &str) -> String {
    if cfg!(windows) { format!("{n}.exe") } else { n.to_string() }
}

/// Cerca ffmpeg/ffprobe: variabile FFMPEG_DIR, cartella dell'eseguibile, PATH, percorsi Homebrew.
pub fn find_tools() -> Option<Tools> {
    let mut dirs: Vec<PathBuf> = vec![];
    if let Some(d) = std::env::var_os("FFMPEG_DIR") {
        dirs.push(PathBuf::from(d));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.to_path_buf());
            dirs.push(p.join("ffmpeg"));
            dirs.push(p.join("bin"));
            dirs.push(p.join("../Frameworks"));
            dirs.push(p.join("../Resources"));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        dirs.push(PathBuf::from(d));
    }
    for d in dirs {
        let (f, p) = (d.join(exe_name("ffmpeg")), d.join(exe_name("ffprobe")));
        if f.is_file() && p.is_file() {
            return Some(Tools { ffmpeg: f, ffprobe: p });
        }
    }
    None
}

#[cfg(windows)]
fn hide(cmd: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
}
#[cfg(not(windows))]
fn hide(cmd: &mut Command) -> &mut Command {
    cmd
}

// ------------------------------------------------------------------- probe

#[derive(Clone, Debug, Default)]
pub struct Probe {
    pub path: PathBuf,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub pix_fmt: String,
    pub transfer: String,
    pub duration: f64,
    pub bitrate_kbps: f64,
    pub audio_codec: String,
    pub audio_channels: u32,
    pub size_bytes: u64,
}

impl Probe {
    pub fn fps(&self) -> f64 {
        self.fps_num as f64 / self.fps_den.max(1) as f64
    }
    pub fn describe(&self) -> String {
        format!(
            "{} {}x{} @ {:.2} fps, {}{}",
            self.codec.to_uppercase(),
            self.width,
            self.height,
            self.fps(),
            self.pix_fmt,
            if self.duration > 0.0 { format!(", {}", fmt_dur(self.duration)) } else { String::new() }
        )
    }
    pub fn is_hdr(&self) -> bool {
        self.transfer == "smpte2084" || self.transfer == "arib-std-b67"
    }
    pub fn bits(&self) -> u32 {
        if self.pix_fmt.contains("10") {
            10
        } else if self.pix_fmt.contains("12") {
            12
        } else {
            8
        }
    }
    pub fn is_420(&self) -> bool {
        self.pix_fmt.starts_with("yuv420") || self.pix_fmt.starts_with("yuvj420") || self.pix_fmt == "nv12" || self.pix_fmt == "p010le"
    }
}

pub fn fmt_dur(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

#[derive(Deserialize)]
struct FfOut {
    streams: Vec<FfStream>,
    format: Option<FfFormat>,
}
#[derive(Deserialize)]
struct FfFormat {
    duration: Option<String>,
    bit_rate: Option<String>,
    size: Option<String>,
}
#[derive(Deserialize)]
struct FfStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    pix_fmt: Option<String>,
    color_transfer: Option<String>,
    channels: Option<u32>,
    duration: Option<String>,
    disposition: Option<serde_json::Value>,
}

fn parse_frac(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.split_once('/')?;
    let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    if a == 0 || b == 0 { None } else { Some((a, b)) }
}

pub fn probe(tools: &Tools, path: &Path) -> Result<Probe> {
    let mut c = Command::new(&tools.ffprobe);
    hide(&mut c);
    let out = c
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()
        .context("impossibile eseguire ffprobe")?;
    if !out.status.success() {
        return Err(anyhow!("ffprobe: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let j: FfOut = serde_json::from_slice(&out.stdout).context("risposta ffprobe non valida")?;
    let v = j
        .streams
        .iter()
        .find(|s| {
            s.codec_type.as_deref() == Some("video")
                && !s
                    .disposition
                    .as_ref()
                    .and_then(|d| d.get("attached_pic"))
                    .and_then(|x| x.as_i64())
                    .is_some_and(|x| x == 1)
        })
        .ok_or_else(|| anyhow!("nessuna traccia video"))?;
    let a = j.streams.iter().find(|s| s.codec_type.as_deref() == Some("audio"));
    let (n, d) = v
        .avg_frame_rate
        .as_deref()
        .and_then(parse_frac)
        .or_else(|| v.r_frame_rate.as_deref().and_then(parse_frac))
        .unwrap_or((30, 1));
    let f = j.format.as_ref();
    let dur = f
        .and_then(|f| f.duration.as_ref())
        .or(v.duration.as_ref())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    Ok(Probe {
        path: path.to_path_buf(),
        codec: v.codec_name.clone().unwrap_or_default(),
        width: v.width.unwrap_or(0),
        height: v.height.unwrap_or(0),
        fps_num: n,
        fps_den: d,
        pix_fmt: v.pix_fmt.clone().unwrap_or_default(),
        transfer: v.color_transfer.clone().unwrap_or_default(),
        duration: dur,
        bitrate_kbps: f.and_then(|f| f.bit_rate.as_ref()).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0) / 1000.0,
        audio_codec: a.and_then(|a| a.codec_name.clone()).unwrap_or_default(),
        audio_channels: a.and_then(|a| a.channels).unwrap_or(0),
        size_bytes: f.and_then(|f| f.size.as_ref()).and_then(|s| s.parse().ok()).unwrap_or(0),
    })
}

// ----------------------------------------------------------------- profili

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    H264,
    Hevc,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    /// GPU senza HEVC (GeForce GTX 900/700…) o massima compatibilità
    H264Hw,
    /// GPU con decoder HEVC 8K (RTX, GTX 10/16, RX 5000+, Apple M, Intel Arc…)
    HevcHw,
    /// 4K H.264 molto leggero: va anche su PC datati
    Light4k,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::H264Hw, Profile::HevcHw, Profile::Light4k];
    pub fn label(self) -> &'static str {
        match self {
            Profile::H264Hw => "GPU senza HEVC (es. GTX 970) — H.264 fino a 4096 px",
            Profile::HevcHw => "GPU con HEVC 8K (RTX, GTX 10/16, RX 5000+, Apple M) — HEVC fino a 8192 px",
            Profile::Light4k => "PC datato / massima compatibilità — H.264 3840 px",
        }
    }
    pub fn limits(self) -> Limits {
        match self {
            // H.264 livello 5.2: 36864 macroblock a frame, 2.073.600 macroblock/s. Larghezza max NVDEC 4096.
            Profile::H264Hw => Limits { codec: Codec::H264, max_w: 4096, max_h: 4096, max_area: 36_864 * 256, max_rate: 2_073_600.0 * 256.0 },
            // HEVC livello 6.1: 35.651.584 px a frame, 2.139.095.040 px/s
            Profile::HevcHw => Limits { codec: Codec::Hevc, max_w: 8192, max_h: 4320, max_area: 35_651_584, max_rate: 2_139_095_040.0 },
            Profile::Light4k => Limits { codec: Codec::H264, max_w: 3840, max_h: 2160, max_area: 3840 * 2160, max_rate: 2_073_600.0 * 256.0 },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub codec: Codec,
    pub max_w: u32,
    pub max_h: u32,
    pub max_area: u64,
    /// pixel al secondo
    pub max_rate: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Priority {
    /// Mantiene i fotogrammi al secondo; se serve riduce la risoluzione
    KeepFps,
    /// Mantiene la risoluzione; se serve dimezza i fotogrammi al secondo
    KeepResolution,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub codec: Codec,
    pub ten_bit: bool,
    pub resized: bool,
    pub fps_halved: bool,
    /// il file rispetta già i limiti del profilo: la conversione non serve
    pub already_ok: bool,
    pub notes: Vec<String>,
}

impl Plan {
    pub fn fps(&self) -> f64 {
        self.fps_num as f64 / self.fps_den.max(1) as f64
    }
    pub fn describe(&self) -> String {
        format!(
            "{}x{} @ {:.2} fps, {}{}",
            self.width,
            self.height,
            self.fps(),
            match self.codec {
                Codec::H264 => "H.264",
                Codec::Hevc => "HEVC",
            },
            if self.ten_bit { " 10 bit" } else { "" }
        )
    }
}

fn floor_to(v: f64, m: u32) -> u32 {
    (((v / m as f64).floor() as u32) * m).max(m)
}

pub fn make_plan(p: &Probe, lim: &Limits, prio: Priority, keep_10bit: bool) -> Plan {
    let (w, h) = (p.width.max(2) as f64, p.height.max(2) as f64);
    let mut notes = vec![];
    let mut s = 1.0f64;
    s = s.min(lim.max_w as f64 / w).min(lim.max_h as f64 / h);
    s = s.min((lim.max_area as f64 / (w * h)).sqrt());
    let (mut fn_, mut fd) = (p.fps_num, p.fps_den.max(1));
    let mut fps = fn_ as f64 / fd as f64;
    let mut halved = false;
    let rate = |s: f64, fps: f64| (w * s) * (h * s) * fps;
    if rate(s, fps) > lim.max_rate {
        match prio {
            Priority::KeepFps => s = (lim.max_rate / (w * h * fps)).sqrt().min(s),
            Priority::KeepResolution => {
                // dimezza i fps finché ci sta (al massimo due volte)
                for _ in 0..2 {
                    if rate(s, fps) <= lim.max_rate {
                        break;
                    }
                    fd *= 2;
                    fps = fn_ as f64 / fd as f64;
                    halved = true;
                }
                if rate(s, fps) > lim.max_rate {
                    s = (lim.max_rate / (w * h * fps)).sqrt().min(s);
                }
            }
        }
    }
    let resized = s < 0.9999;
    let (ow, oh) = if resized {
        // multipli di 16 (macroblock): decodifica più efficiente; mai sopra i limiti
        (floor_to(w * s, 16), floor_to(h * s, 16))
    } else {
        (p.width & !1, p.height & !1)
    };
    // stesso fps ridotto a frazione corretta
    if halved {
        notes.push(format!("fotogrammi al secondo dimezzati ({:.2} → {:.2}) per restare nei limiti del decoder", p.fps(), fps));
    }
    let ten_bit = keep_10bit && lim.codec == Codec::Hevc && p.bits() >= 10;
    if p.is_hdr() && !ten_bit {
        notes.push("il video è HDR: in 8 bit i colori risultano appiattiti. Usa il profilo HEVC con «Mantieni 10 bit».".into());
    }
    if p.fps() > 61.0 && lim.codec == Codec::H264 && !halved {
        notes.push("frame rate alto: verifica la fluidità in riproduzione".into());
    }
    // già adatto?
    let codec_ok = match lim.codec {
        Codec::H264 => p.codec == "h264",
        Codec::Hevc => p.codec == "hevc",
    };
    let fmt_ok = p.is_420() && (p.bits() == 8 || (ten_bit && p.bits() == 10));
    let already_ok = codec_ok
        && fmt_ok
        && !resized
        && !halved
        && p.width as u64 * p.height as u64 <= lim.max_area
        && rate(1.0, p.fps()) <= lim.max_rate;
    if resized {
        notes.push(format!("ridimensionato da {}x{} a {}x{}", p.width, p.height, ow, oh));
    }
    // fps invariati: numeratore/denominatore originali
    if !halved {
        fn_ = p.fps_num;
        fd = p.fps_den.max(1);
    }
    Plan { width: ow, height: oh, fps_num: fn_, fps_den: fd, codec: lim.codec, ten_bit, resized, fps_halved: halved, already_ok, notes }
}

/// Livello H.264 minimo per dimensioni e frame rate.
pub fn h264_level(w: u32, h: u32, fps: f64) -> &'static str {
    let mbs = (w.div_ceil(16) * h.div_ceil(16)) as f64;
    let mbps = mbs * fps;
    const T: [(&str, f64, f64); 9] = [
        ("4.0", 8192.0, 245_760.0),
        ("4.2", 8704.0, 522_240.0),
        ("5.0", 22_080.0, 589_824.0),
        ("5.1", 36_864.0, 983_040.0),
        ("5.2", 36_864.0, 2_073_600.0),
        ("6.0", 139_264.0, 4_177_920.0),
        ("6.1", 139_264.0, 8_355_840.0),
        ("6.2", 139_264.0, 16_711_680.0),
        ("6.2", f64::MAX, f64::MAX),
    ];
    T.iter().find(|(_, fs, r)| mbs <= *fs && mbps <= *r).map(|t| t.0).unwrap_or("6.2")
}

// ---------------------------------------------------------------- encoder

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoder {
    /// CPU: qualità migliore, più lento
    Software,
    Nvenc,
    VideoToolbox,
    Amf,
    Qsv,
}

impl Encoder {
    pub fn label(self) -> &'static str {
        match self {
            Encoder::Software => "CPU (x264/x265) — qualità migliore, lento",
            Encoder::Nvenc => "NVIDIA NVENC — veloce",
            Encoder::VideoToolbox => "Apple VideoToolbox — veloce",
            Encoder::Amf => "AMD AMF — veloce",
            Encoder::Qsv => "Intel Quick Sync — veloce",
        }
    }
    pub fn ffmpeg_name(self, c: Codec) -> &'static str {
        match (self, c) {
            (Encoder::Software, Codec::H264) => "libx264",
            (Encoder::Software, Codec::Hevc) => "libx265",
            (Encoder::Nvenc, Codec::H264) => "h264_nvenc",
            (Encoder::Nvenc, Codec::Hevc) => "hevc_nvenc",
            (Encoder::VideoToolbox, Codec::H264) => "h264_videotoolbox",
            (Encoder::VideoToolbox, Codec::Hevc) => "hevc_videotoolbox",
            (Encoder::Amf, Codec::H264) => "h264_amf",
            (Encoder::Amf, Codec::Hevc) => "hevc_amf",
            (Encoder::Qsv, Codec::H264) => "h264_qsv",
            (Encoder::Qsv, Codec::Hevc) => "hevc_qsv",
        }
    }
}

/// Encoder presenti nella build di ffmpeg (la presenza non garantisce che l'hardware ci sia).
pub fn available_encoders(tools: &Tools, codec: Codec) -> Vec<Encoder> {
    let mut c = Command::new(&tools.ffmpeg);
    hide(&mut c);
    let Ok(out) = c.args(["-hide_banner", "-encoders"]).output() else { return vec![Encoder::Software] };
    let txt = String::from_utf8_lossy(&out.stdout);
    let has = |n: &str| txt.lines().any(|l| l.split_whitespace().nth(1) == Some(n));
    let mut v = vec![];
    for e in [Encoder::Software, Encoder::Nvenc, Encoder::VideoToolbox, Encoder::Amf, Encoder::Qsv] {
        if has(e.ffmpeg_name(codec)) {
            v.push(e);
        }
    }
    if v.is_empty() {
        v.push(Encoder::Software);
    }
    v
}

#[derive(Clone, Debug)]
pub struct Options {
    pub profile: Profile,
    pub priority: Priority,
    pub encoder: Encoder,
    /// 1 (piccolo) … 5 (massima qualità)
    pub quality: u8,
    /// 0 veloce, 1 equilibrato, 2 lento (solo CPU)
    pub speed: u8,
    pub hw_decode: bool,
    pub keep_10bit: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { profile: Profile::H264Hw, priority: Priority::KeepFps, encoder: Encoder::Software, quality: 4, speed: 1, hw_decode: true, keep_10bit: true }
    }
}

fn crf(q: u8) -> u32 {
    [28, 24, 21, 18, 15][(q.clamp(1, 5) - 1) as usize]
}

/// Argomenti ffmpeg per un tentativo.
pub fn build_args(p: &Probe, plan: &Plan, o: &Options, enc: Encoder, hw_decode: bool, out: &Path) -> Vec<String> {
    let mut a: Vec<String> = vec!["-hide_banner".into(), "-y".into(), "-nostdin".into(), "-loglevel".into(), "error".into()];
    if hw_decode {
        a.extend(["-hwaccel".into(), "auto".into()]);
    }
    a.extend(["-i".into(), p.path.to_string_lossy().into_owned()]);
    // un solo flusso video, tutte le tracce audio; niente sottotitoli/dati
    a.extend(["-map", "0:v:0", "-map", "0:a?", "-sn", "-dn", "-map_metadata", "0"].map(String::from));
    let pix = if plan.ten_bit { "yuv420p10le" } else { "yuv420p" };
    let mut vf = vec![];
    if plan.resized {
        vf.push(format!("scale={}:{}:flags=lanczos+accurate_rnd+full_chroma_int", plan.width, plan.height));
    } else if plan.width != p.width || plan.height != p.height {
        vf.push(format!("scale={}:{}", plan.width, plan.height));
    }
    if plan.fps_halved {
        vf.push(format!("fps={}/{}", plan.fps_num, plan.fps_den));
    }
    vf.push(format!("format={pix}"));
    a.extend(["-vf".into(), vf.join(",")]);
    let fps = plan.fps();
    let gop = ((fps * 2.0).round() as u32).max(1);
    let q = o.quality;
    let c = crf(q);
    let (maxrate, bufsize) = match plan.codec {
        Codec::H264 => ("100M", "150M"),
        Codec::Hevc => ("160M", "240M"),
    };
    let name = enc.ffmpeg_name(plan.codec);
    a.extend(["-c:v".into(), name.into()]);
    match (enc, plan.codec) {
        (Encoder::Software, Codec::H264) => {
            let preset = ["veryfast", "medium", "slow"][o.speed.min(2) as usize];
            a.extend(
                [
                    "-preset", preset, "-crf", &c.to_string(), "-profile:v", "high", "-level", h264_level(plan.width, plan.height, fps),
                    "-maxrate", maxrate, "-bufsize", bufsize, "-g", &gop.to_string(), "-bf", "3", "-threads", "0",
                ]
                .map(String::from),
            );
        }
        (Encoder::Software, Codec::Hevc) => {
            let preset = ["veryfast", "medium", "slow"][o.speed.min(2) as usize];
            let xp = format!("keyint={gop}:log-level=error:vbv-maxrate=160000:vbv-bufsize=240000");
            a.extend(["-preset", preset, "-crf", &(c + 2).to_string(), "-x265-params", &xp, "-tag:v", "hvc1"].map(String::from));
            if plan.ten_bit {
                a.extend(["-profile:v", "main10"].map(String::from));
            }
        }
        (Encoder::Nvenc, cdc) => {
            a.extend(
                [
                    "-preset", "p5", "-tune", "hq", "-rc", "vbr", "-cq", &(c + 1).to_string(), "-b:v", "0", "-maxrate", maxrate, "-bufsize", bufsize,
                    "-g", &gop.to_string(), "-spatial-aq", "1",
                ]
                .map(String::from),
            );
            if cdc == Codec::H264 {
                a.extend(["-profile:v", "high", "-level", h264_level(plan.width, plan.height, fps), "-bf", "2"].map(String::from));
            } else {
                a.extend(["-tag:v", "hvc1"].map(String::from));
                if plan.ten_bit {
                    a.extend(["-profile:v", "main10"].map(String::from));
                }
            }
        }
        (Encoder::VideoToolbox, cdc) => {
            // niente CRF: bitrate in base ai pixel/s (bit per pixel tipici)
            let bpp = if cdc == Codec::H264 { [0.05, 0.08, 0.11, 0.15, 0.20][(q - 1) as usize] } else { [0.03, 0.05, 0.07, 0.09, 0.12][(q - 1) as usize] };
            let br = (plan.width as f64 * plan.height as f64 * fps * bpp / 1e6).round().max(8.0) as u32;
            a.extend(["-b:v".into(), format!("{br}M"), "-maxrate".into(), format!("{}M", br * 3 / 2), "-g".into(), gop.to_string()]);
            if cdc == Codec::H264 {
                a.extend(["-profile:v", "high"].map(String::from));
            } else {
                a.extend(["-tag:v", "hvc1"].map(String::from));
            }
        }
        (Encoder::Amf, cdc) => {
            a.extend(["-quality", "quality", "-rc", "cqp", "-qp_i", &c.to_string(), "-qp_p", &(c + 2).to_string(), "-g", &gop.to_string()].map(String::from));
            if cdc == Codec::Hevc {
                a.extend(["-tag:v", "hvc1"].map(String::from));
            }
        }
        (Encoder::Qsv, cdc) => {
            a.extend(["-global_quality", &c.to_string(), "-g", &gop.to_string()].map(String::from));
            if cdc == Codec::Hevc {
                a.extend(["-tag:v", "hvc1"].map(String::from));
            }
        }
    }
    // audio: copia se compatibile con MP4, altrimenti AAC
    let copy_ok = matches!(p.audio_codec.as_str(), "aac" | "ac3" | "eac3" | "mp3" | "alac" | "opus");
    if copy_ok {
        a.extend(["-c:a", "copy"].map(String::from));
    } else if !p.audio_codec.is_empty() {
        a.extend(["-c:a", "aac", "-b:a", &format!("{}k", (p.audio_channels.max(2) * 160).min(640))].map(String::from));
    }
    a.extend(["-movflags", "+faststart", "-progress", "pipe:1", "-nostats"].map(String::from));
    a.push(out.to_string_lossy().into_owned());
    a
}

pub fn default_output(input: &Path, dir: Option<&Path>, plan: &Plan) -> PathBuf {
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
    let dir = dir.map(|d| d.to_path_buf()).or_else(|| input.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    let tag = format!("{}p_hw", plan.height.max(plan.width / 2));
    let mut n = 0;
    loop {
        let name = if n == 0 { format!("{stem}_{tag}.mp4") } else { format!("{stem}_{tag}_{n}.mp4") };
        let p = dir.join(name);
        if !p.exists() && p != input {
            return p;
        }
        n += 1;
    }
}

// --------------------------------------------------------------- esecuzione

#[derive(Debug, Clone)]
pub enum Event {
    Progress { frac: f64, speed: f64, eta: Option<Duration> },
    Log(String),
    Done(Result<PathBuf, String>),
}

fn run_once(tools: &Tools, args: &[String], duration: f64, tx: &Sender<Event>, cancel: &AtomicBool) -> Result<(), String> {
    let mut cmd = Command::new(&tools.ffmpeg);
    hide(&mut cmd);
    let mut child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("impossibile avviare ffmpeg: {e}"))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let txp = tx.clone();
    let start = Instant::now();
    let t1 = std::thread::spawn(move || {
        let mut speed = 0.0;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(v) = line.strip_prefix("out_time_us=").or_else(|| line.strip_prefix("out_time_ms=")) {
                if let Ok(us) = v.trim().parse::<f64>() {
                    let secs = us / 1e6;
                    let frac = if duration > 0.0 { (secs / duration).clamp(0.0, 1.0) } else { 0.0 };
                    let el = start.elapsed().as_secs_f64().max(0.001);
                    speed = if secs > 0.0 { secs / el } else { speed };
                    let eta = if speed > 0.0 && duration > 0.0 { Some(Duration::from_secs_f64(((duration - secs) / speed).max(0.0))) } else { None };
                    let _ = txp.send(Event::Progress { frac, speed, eta });
                }
            }
        }
    });
    let txe = tx.clone();
    let t2 = std::thread::spawn(move || {
        let mut tail: Vec<String> = vec![];
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = txe.send(Event::Log(line.clone()));
            tail.push(line);
            if tail.len() > 12 {
                tail.remove(0);
            }
        }
        tail
    });
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = t1.join();
            let _ = t2.join();
            return Err("annullato".into());
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(80)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let _ = t1.join();
    let tail = t2.join().unwrap_or_default();
    if status.success() { Ok(()) } else { Err(tail.last().cloned().unwrap_or_else(|| format!("ffmpeg terminato con {status}"))) }
}

/// Converte un file provando, in ordine: encoder scelto con decodifica hardware, senza decodifica hardware,
/// poi encoder software. Ritorna il percorso scritto.
pub fn convert(tools: &Tools, p: &Probe, plan: &Plan, o: &Options, out: &Path, tx: &Sender<Event>, cancel: &AtomicBool) -> Result<PathBuf, String> {
    let mut attempts: Vec<(Encoder, bool)> = vec![];
    if o.hw_decode {
        attempts.push((o.encoder, true));
    }
    attempts.push((o.encoder, false));
    if o.encoder != Encoder::Software {
        attempts.push((Encoder::Software, false));
    }
    let mut last_err = String::new();
    for (i, (enc, hwd)) in attempts.iter().enumerate() {
        let args = build_args(p, plan, o, *enc, *hwd, out);
        let _ = tx.send(Event::Log(format!(
            "Tentativo {}: encoder {}{}",
            i + 1,
            enc.ffmpeg_name(plan.codec),
            if *hwd { " + decodifica hardware" } else { "" }
        )));
        match run_once(tools, &args, p.duration, tx, cancel) {
            Ok(()) => return Ok(out.to_path_buf()),
            Err(e) if e == "annullato" => {
                let _ = std::fs::remove_file(out);
                return Err(e);
            }
            Err(e) => {
                let _ = tx.send(Event::Log(format!("Non riuscito: {e}")));
                last_err = e;
                let _ = std::fs::remove_file(out);
            }
        }
    }
    Err(last_err)
}

// ------------------------------------------------------------ rilevamento GPU

pub fn detect_gpu() -> Option<String> {
    let mut c;
    if cfg!(windows) {
        c = Command::new("powershell");
        hide(&mut c);
        c.args(["-NoProfile", "-Command", "(Get-CimInstance Win32_VideoController).Name -join ';'"]);
    } else if cfg!(target_os = "macos") {
        c = Command::new("system_profiler");
        c.args(["SPDisplaysDataType"]);
    } else {
        c = Command::new("sh");
        c.args(["-c", "lspci 2>/dev/null | grep -iE 'vga|3d'"]);
    }
    let out = c.output().ok()?;
    let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if txt.is_empty() {
        return None;
    }
    if cfg!(target_os = "macos") {
        let m: Vec<&str> = txt.lines().filter(|l| l.contains("Chipset Model")).map(|l| l.split(':').nth(1).unwrap_or("").trim()).collect();
        return if m.is_empty() { None } else { Some(m.join("; ")) };
    }
    Some(txt.lines().take(3).collect::<Vec<_>>().join("; "))
}

/// Suggerimento del profilo in base al nome della GPU. In dubbio: H.264 (funziona ovunque).
pub fn suggest_profile(gpu: &str) -> (Profile, &'static str) {
    let g = gpu.to_lowercase();
    let has = |s: &str| g.contains(s);
    let nvidia_old = ["gtx 9", "gtx 7", "gtx 6", "gtx 5", "gtx 4", "gt 7", "gt 6", "gtx titan"].iter().any(|s| has(s));
    if nvidia_old {
        return (Profile::H264Hw, "scheda NVIDIA senza decoder HEVC 8K");
    }
    let modern = has("rtx") || has("gtx 16") || has("gtx 10") || has("apple m") || has("apple") || has("arc ")
        || ["rx 5", "rx 6", "rx 7", "rx 9"].iter().any(|s| has(s));
    if modern {
        return (Profile::HevcHw, "GPU con decodifica HEVC fino a 8K");
    }
    (Profile::H264Hw, "GPU non riconosciuta: scelta la modalità più compatibile")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(w: u32, h: u32, n: u32, d: u32, codec: &str, pix: &str) -> Probe {
        Probe { path: "x.mp4".into(), codec: codec.into(), width: w, height: h, fps_num: n, fps_den: d, pix_fmt: pix.into(), duration: 100.0, ..Default::default() }
    }

    #[test]
    fn user_file_on_gtx970() {
        // il file dell'utente: HEVC 7200x3600 @ 59.94
        let p = probe(7200, 3600, 60000, 1001, "hevc", "yuv420p");
        let plan = make_plan(&p, &Profile::H264Hw.limits(), Priority::KeepFps, true);
        assert_eq!((plan.width, plan.height), (4096, 2048));
        assert_eq!((plan.fps_num, plan.fps_den), (60000, 1001));
        assert!(!plan.fps_halved && !plan.already_ok && plan.codec == Codec::H264);
        assert_eq!(h264_level(4096, 2048, 59.94), "5.2");
        // non supera i limiti del livello
        assert!(plan.width as u64 * plan.height as u64 <= 36_864 * 256);
    }

    #[test]
    fn keep_resolution_halves_fps() {
        let p = probe(7680, 3840, 60, 1, "h264", "yuv420p");
        let plan = make_plan(&p, &Profile::H264Hw.limits(), Priority::KeepResolution, true);
        assert_eq!((plan.width, plan.height), (4096, 2048));
        // 4096x2048x60 = 503M/s < 530M/s: entra senza dimezzare
        assert!(!plan.fps_halved);
        let p = probe(7680, 3840, 120, 1, "h264", "yuv420p");
        let plan = make_plan(&p, &Profile::H264Hw.limits(), Priority::KeepResolution, true);
        assert!(plan.fps_halved && plan.fps_num == 120 && plan.fps_den == 2);
    }

    #[test]
    fn keep_fps_shrinks_at_high_rate() {
        let p = probe(7680, 3840, 120, 1, "hevc", "yuv420p");
        let plan = make_plan(&p, &Profile::H264Hw.limits(), Priority::KeepFps, true);
        assert!(!plan.fps_halved);
        assert!(plan.width as f64 * plan.height as f64 * 120.0 <= 2_073_600.0 * 256.0);
    }

    #[test]
    fn hevc_8k_keeps_file_when_ok() {
        let p = probe(7200, 3600, 60000, 1001, "hevc", "yuv420p");
        let plan = make_plan(&p, &Profile::HevcHw.limits(), Priority::KeepFps, true);
        assert!(plan.already_ok);
        // 4:2:2 non va bene per l'hardware
        let p = probe(7200, 3600, 60000, 1001, "hevc", "yuv422p10le");
        assert!(!make_plan(&p, &Profile::HevcHw.limits(), Priority::KeepFps, true).already_ok);
    }

    #[test]
    fn already_ok_h264_small() {
        let p = probe(3840, 1920, 30, 1, "h264", "yuv420p");
        assert!(make_plan(&p, &Profile::H264Hw.limits(), Priority::KeepFps, true).already_ok);
    }

    #[test]
    fn gpu_suggestions() {
        assert_eq!(suggest_profile("NVIDIA GeForce GTX 970").0, Profile::H264Hw);
        assert_eq!(suggest_profile("NVIDIA GeForce RTX 3060").0, Profile::HevcHw);
        assert_eq!(suggest_profile("Apple M4 Pro").0, Profile::HevcHw);
        assert_eq!(suggest_profile("AMD Radeon RX 6700 XT").0, Profile::HevcHw);
        assert_eq!(suggest_profile("boh").0, Profile::H264Hw);
    }

    #[test]
    fn args_for_user_file() {
        let p = probe(7200, 3600, 60000, 1001, "hevc", "yuv420p");
        let plan = make_plan(&p, &Profile::H264Hw.limits(), Priority::KeepFps, true);
        let a = build_args(&p, &plan, &Options::default(), Encoder::Software, false, Path::new("o.mp4")).join(" ");
        assert!(a.contains("scale=4096:2048"));
        assert!(a.contains("-c:v libx264") && a.contains("-level 5.2") && a.contains("-profile:v high"));
        assert!(a.contains("-g 120") && a.contains("+faststart"));
        assert!(!a.contains("fps="));
    }
}
