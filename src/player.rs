//! Wrapper di libmpv: decodifica hardware, rete, sottotitoli, HDR, tracce.

use crate::settings::Settings;
use anyhow::{Result, anyhow};
use libmpv2::events::Event;
use libmpv2::mpv_end_file_reason;
use libmpv2::Mpv;

#[derive(Clone, Debug, Default)]
pub struct Track {
    pub id: i64,
    pub kind: String, // "audio" | "sub" | "video"
    pub label: String,
    pub selected: bool,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub path: String,
    pub title: String,
    pub pos: f64,
    pub dur: f64,
    pub paused: bool,
    pub volume: f64,
    pub mute: bool,
    pub speed: f64,
    pub vw: i64,
    pub vh: i64,
    pub fps: f64,
    pub hwdec: String,
    pub codec: String,
    pub pixfmt: String,
    pub primaries: String,
    pub gamma: String,
    pub bitrate_kbps: f64,
    pub dropped: i64,
    pub dec_dropped: i64,
    pub buffering: bool,
    pub cache_s: f64,
    pub loop_file: bool,
    pub sub_text: String,
    pub audio_channels: i64,
    pub idle: bool,
    pub eof: bool,
    pub spatial_active: bool,
}

pub enum Ev {
    FileLoaded,
    Ended { error: bool },
}

pub struct Player {
    pub mpv: &'static Mpv,
    pub tracks: Vec<Track>,
    pub state: State,
    last_path: String,
}

impl Player {
    pub fn new(settings: &Settings) -> Result<Player> {
        let s = settings.clone();
        let mpv = Mpv::with_initializer(move |init| {
            // Il rendering è gestito da noi (render API di libmpv)
            init.set_option("vo", "libmpv")?;
            init.set_option("hwdec", s.hwdec.as_str())?;
            init.set_option("gpu-hwdec-interop", "auto")?;
            init.set_option("hwdec-codecs", "all")?;
            // CPU: se il decoder hardware non basta, usa tutti i core
            init.set_option("vd-lavc-threads", 0i64)?;
            init.set_option("vd-lavc-dr", "yes")?;
            init.set_option("vd-lavc-fast", "yes")?;
            init.set_option("vd-lavc-skiploopfilter", "none")?;
            // Cache grande: 8K ad alto bitrate
            init.set_option("cache", "yes")?;
            init.set_option("demuxer-max-bytes", format!("{}MiB", s.cache_mib).as_str())?;
            init.set_option("demuxer-max-back-bytes", "128MiB")?;
            init.set_option("demuxer-readahead-secs", 30i64)?;
            // Niente OSD/OSC di mpv: l'interfaccia è nostra
            init.set_option("osd-level", 0i64)?;
            init.set_option("osc", "no")?;
            init.set_option("input-default-bindings", "no")?;
            init.set_option("input-vo-keyboard", "no")?;
            init.set_option("terminal", "no")?;
            // Il video viene mappato su una sfera: niente scaling/filtri inutili a dimensione nativa
            init.set_option("scale", "bilinear")?;
            init.set_option("cscale", "bilinear")?;
            init.set_option("dither-depth", "8")?;
            init.set_option("deband", "no")?;
            init.set_option("correct-downscaling", "no")?;
            init.set_option("blend-subtitles", "no")?;
            // HDR -> SDR con tone mapping dinamico
            init.set_option("hdr-compute-peak", "yes")?;
            init.set_option("tone-mapping", "auto")?;
            init.set_option("target-colorspace-hint", "no")?;
            // Sottotitoli: li disegniamo noi in coordinate schermo (non vanno deformati sulla sfera)
            init.set_option("sub-auto", "fuzzy")?;
            init.set_option("sid", "auto")?;
            init.set_option("sub-visibility", "no")?;
            init.set_option("ytdl", if s.ytdl { "yes" } else { "no" })?;
            init.set_option("ytdl-format", "bestvideo[height<=?4320]+bestaudio/best")?;
            init.set_option("keep-open", "yes")?;
            init.set_option("save-position-on-quit", "no")?;
            init.set_option("audio-display", "no")?;
            init.set_option("volume", s.volume)?;
            init.set_option("volume-max", 130i64)?;
            init.set_option("audio-channels", "auto-safe")?;
            init.set_option("audio-client-name", "Pano360")?;
            if s.video_sync_display {
                init.set_option("video-sync", "display-resample")?;
                init.set_option("interpolation", "no")?;
            }
            Ok(())
        })
        .map_err(|e| anyhow!("impossibile inizializzare libmpv: {e}"))?;
        let mpv: &'static Mpv = Box::leak(Box::new(mpv));
        let mut st = State::default();
        st.volume = settings.volume;
        st.speed = 1.0;
        Ok(Player { mpv, tracks: vec![], state: st, last_path: String::new() })
    }

    fn cmd(&self, name: &str, args: &[&str]) {
        let _ = self.mpv.command(name, args);
    }

    pub fn load(&mut self, path: &str, start: Option<f64>, paused: bool) {
        let _ = self.mpv.set_property(
            "start",
            match start {
                Some(s) if s > 3.0 => format!("{s:.1}"),
                _ => "none".to_string(),
            }
            .as_str(),
        );
        self.cmd("loadfile", &[path, "replace"]);
        let _ = self.mpv.set_property("pause", paused);
        self.state.path = path.to_string();
        self.state.pos = 0.0;
        self.state.dur = 0.0;
        self.tracks.clear();
    }

    pub fn stop(&self) {
        self.cmd("stop", &[]);
    }

    pub fn toggle_pause(&self) {
        let p: bool = self.mpv.get_property("pause").unwrap_or(false);
        let eof: bool = self.mpv.get_property("eof-reached").unwrap_or(false);
        if eof && p {
            self.cmd("seek", &["0", "absolute"]);
        }
        let _ = self.mpv.set_property("pause", !p);
    }

    pub fn seek_rel(&self, secs: f64) {
        self.cmd("seek", &[&format!("{secs}"), "relative", "exact"]);
    }

    pub fn seek_abs(&self, secs: f64) {
        self.cmd("seek", &[&format!("{secs}"), "absolute", "exact"]);
    }

    pub fn frame_step(&self, back: bool) {
        self.cmd(if back { "frame-back-step" } else { "frame-step" }, &[]);
    }

    pub fn set_volume(&self, v: f64) {
        let _ = self.mpv.set_property("volume", v.clamp(0.0, 130.0));
    }

    pub fn toggle_mute(&self) {
        let m: bool = self.mpv.get_property("mute").unwrap_or(false);
        let _ = self.mpv.set_property("mute", !m);
    }

    pub fn set_speed(&self, s: f64) {
        let _ = self.mpv.set_property("speed", s.clamp(0.1, 4.0));
    }

    pub fn toggle_loop(&self) {
        let l = self.state.loop_file;
        let _ = self.mpv.set_property("loop-file", if l { "no" } else { "inf" });
    }

    pub fn set_audio(&self, id: i64) {
        let _ = self.mpv.set_property("aid", id);
    }

    pub fn set_sub(&self, id: Option<i64>) {
        let _ = match id {
            Some(i) => self.mpv.set_property("sid", i),
            None => self.mpv.set_property("sid", "no"),
        };
        let _ = self.mpv.set_property("sub-visibility", id.is_some());
    }

    pub fn load_sub(&self, path: &str) {
        self.cmd("sub-add", &[path, "select"]);
        let _ = self.mpv.set_property("sub-visibility", true);
    }

    pub fn set_af(&self, spec: &str) {
        let _ = self.mpv.set_property("af", spec);
    }

    pub fn af_command(&self, label: &str, cmd: &str, arg: &str, target: &str) {
        let _ = self.mpv.command("af-command", &[label, cmd, arg, target]);
    }

    /// Svuota la coda eventi di mpv. Va chiamata spesso.
    pub fn drain_events(&mut self) -> Vec<Ev> {
        let mut out = vec![];
        while let Some(ev) = self.mpv.wait_event(0.0) {
            match ev {
                Ok(Event::FileLoaded) => out.push(Ev::FileLoaded),
                Ok(Event::EndFile(r)) => {
                    out.push(Ev::Ended { error: r == mpv_end_file_reason::Error });
                }
                Ok(Event::Shutdown) => break,
                _ => {}
            }
        }
        out
    }

    fn g<T: libmpv2::GetData>(&self, n: &str) -> Option<T> {
        self.mpv.get_property::<T>(n).ok()
    }

    /// Aggiorna lo stato leggendo le proprietà di mpv (poche chiamate, economiche).
    pub fn poll(&mut self) {
        let s = &mut self.state;
        let m = self.mpv;
        s.pos = m.get_property::<f64>("time-pos").unwrap_or(s.pos);
        s.dur = m.get_property::<f64>("duration").unwrap_or(0.0);
        s.paused = m.get_property::<bool>("pause").unwrap_or(false);
        s.volume = m.get_property::<f64>("volume").unwrap_or(s.volume);
        s.mute = m.get_property::<bool>("mute").unwrap_or(false);
        s.speed = m.get_property::<f64>("speed").unwrap_or(1.0);
        s.vw = m.get_property::<i64>("video-params/w").unwrap_or(0);
        s.vh = m.get_property::<i64>("video-params/h").unwrap_or(0);
        s.idle = m.get_property::<bool>("idle-active").unwrap_or(true);
        s.eof = m.get_property::<bool>("eof-reached").unwrap_or(false);
        s.buffering = m.get_property::<bool>("paused-for-cache").unwrap_or(false);
        s.loop_file = m
            .get_property::<String>("loop-file")
            .map(|v| v == "inf" || v == "yes")
            .unwrap_or(false);
        s.sub_text = m.get_property::<String>("sub-text").unwrap_or_default();
        s.audio_channels = m.get_property::<i64>("audio-params/channel-count").unwrap_or(0);
        s.title = m.get_property::<String>("media-title").unwrap_or_default();
    }

    /// Informazioni più “pesanti”, da leggere solo quando il pannello info è aperto.
    pub fn poll_info(&mut self) {
        let m = self.mpv;
        let s = &mut self.state;
        s.fps = m
            .get_property::<f64>("estimated-vf-fps")
            .or_else(|_| m.get_property::<f64>("container-fps"))
            .unwrap_or(0.0);
        s.hwdec = m.get_property::<String>("hwdec-current").unwrap_or_default();
        s.codec = m.get_property::<String>("video-codec").unwrap_or_default();
        s.pixfmt = m.get_property::<String>("video-params/pixelformat").unwrap_or_default();
        s.primaries = m.get_property::<String>("video-params/primaries").unwrap_or_default();
        s.gamma = m.get_property::<String>("video-params/gamma").unwrap_or_default();
        s.bitrate_kbps = m.get_property::<f64>("video-bitrate").unwrap_or(0.0) / 1000.0;
        s.dropped = m.get_property::<i64>("frame-drop-count").unwrap_or(0);
        s.dec_dropped = m.get_property::<i64>("decoder-frame-drop-count").unwrap_or(0);
        s.cache_s = m.get_property::<f64>("demuxer-cache-duration").unwrap_or(0.0);
    }

    pub fn refresh_tracks(&mut self) {
        let n: i64 = self.g("track-list/count").unwrap_or(0);
        let mut v = vec![];
        for i in 0..n {
            let kind: String = self.g(&format!("track-list/{i}/type")).unwrap_or_default();
            if kind != "audio" && kind != "sub" {
                continue;
            }
            let id: i64 = self.g(&format!("track-list/{i}/id")).unwrap_or(0);
            let lang: String = self.g(&format!("track-list/{i}/lang")).unwrap_or_default();
            let title: String = self.g(&format!("track-list/{i}/title")).unwrap_or_default();
            let codec: String = self.g(&format!("track-list/{i}/codec")).unwrap_or_default();
            let ch: i64 = self.g(&format!("track-list/{i}/demux-channel-count")).unwrap_or(0);
            let selected: bool = self.g(&format!("track-list/{i}/selected")).unwrap_or(false);
            let mut label = format!("#{id}");
            if !lang.is_empty() {
                label += &format!(" {lang}");
            }
            if !title.is_empty() {
                label += &format!(" — {title}");
            }
            if kind == "audio" {
                label += &format!(" [{codec}, {ch} ch]");
            }
            v.push(Track { id, kind, label, selected });
        }
        self.tracks = v;
        self.last_path = self.state.path.clone();
    }

    pub fn tracks_stale(&self) -> bool {
        self.last_path != self.state.path
    }
}
