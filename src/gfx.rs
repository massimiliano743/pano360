//! Pipeline grafica: texture video (FBO riempito da mpv) -> shader di proiezione -> schermo.

use anyhow::{Result, anyhow};
use glow::HasContext;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const VERT: &str = r#"#version 330 core
out vec2 v_pos;
void main() {
    vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    v_pos = p * 2.0 - 1.0;
    gl_Position = vec4(v_pos, 0.0, 1.0);
}"#;
const FRAG: &str = include_str!("projection.frag");

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Projection {
    Equirect360,
    Equirect180,
    Cubemap,
    Eac,
    Fisheye180,
    Flat,
}

impl Projection {
    pub const ALL: [Projection; 6] = [
        Projection::Equirect360,
        Projection::Equirect180,
        Projection::Cubemap,
        Projection::Eac,
        Projection::Fisheye180,
        Projection::Flat,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Projection::Equirect360 => "Equirettangolare 360°",
            Projection::Equirect180 => "VR180 (equirettangolare 180°)",
            Projection::Cubemap => "Cubemap 3x2",
            Projection::Eac => "EAC (YouTube)",
            Projection::Fisheye180 => "Fisheye 180°",
            Projection::Flat => "Piatto (non 360)",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s {
            "equirect" | "360" => Self::Equirect360,
            "vr180" | "180" => Self::Equirect180,
            "cube" | "cubemap" => Self::Cubemap,
            "eac" => Self::Eac,
            "fisheye" => Self::Fisheye180,
            "flat" => Self::Flat,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Stereo {
    Mono,
    TopBottom,
    SideBySide,
}

impl Stereo {
    pub const ALL: [Stereo; 3] = [Stereo::Mono, Stereo::TopBottom, Stereo::SideBySide];
    pub fn label(self) -> &'static str {
        match self {
            Stereo::Mono => "Mono (2D)",
            Stereo::TopBottom => "3D sopra/sotto",
            Stereo::SideBySide => "3D affiancato",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s {
            "mono" => Self::Mono,
            "tb" | "ou" => Self::TopBottom,
            "sbs" | "lr" => Self::SideBySide,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ViewMode {
    Rectilinear,
    LittlePlanet,
    Fisheye,
}

impl ViewMode {
    pub const ALL: [ViewMode; 3] = [ViewMode::Rectilinear, ViewMode::LittlePlanet, ViewMode::Fisheye];
    pub fn label(self) -> &'static str {
        match self {
            ViewMode::Rectilinear => "Normale",
            ViewMode::LittlePlanet => "Little planet",
            ViewMode::Fisheye => "Fisheye",
        }
    }
    pub fn max_fov(self) -> f32 {
        match self {
            ViewMode::Rectilinear => 140.0,
            _ => 340.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum StereoOut {
    /// Mostra un solo occhio (2D)
    Single,
    Anaglyph,
    /// Due metà affiancate (per visori a lenti / cardboard)
    Split,
}

impl StereoOut {
    pub const ALL: [StereoOut; 3] = [StereoOut::Single, StereoOut::Anaglyph, StereoOut::Split];
    pub fn label(self) -> &'static str {
        match self {
            StereoOut::Single => "Un occhio (2D)",
            StereoOut::Anaglyph => "Anaglifo rosso/ciano",
            StereoOut::Split => "Split affiancato (visore)",
        }
    }
}

/// Descrive come interpretare i pixel del video.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub projection: Projection,
    pub stereo: Stereo,
    pub swap_eyes: bool,
    /// estensione angolare in gradi (equirettangolare)
    pub hfov: f32,
    pub vfov: f32,
    /// fov del fisheye sorgente (gradi)
    pub fisheye_fov: f32,
    /// ordine facce cubemap in ordine di slot (r,l,u,d,f,b) e rotazioni (0..3)
    pub cube_order: String,
    pub cube_rot: String,
    pub cube_cols: i32,
    pub cube_rows: i32,
}

impl Default for Source {
    fn default() -> Self {
        Source::new(Projection::Equirect360, Stereo::Mono)
    }
}

impl Source {
    pub fn new(projection: Projection, stereo: Stereo) -> Self {
        let mut s = Source {
            projection,
            stereo,
            swap_eyes: false,
            hfov: 360.0,
            vfov: 180.0,
            fisheye_fov: 180.0,
            cube_order: "rludfb".into(),
            cube_rot: "000000".into(),
            cube_cols: 3,
            cube_rows: 2,
        };
        s.set_projection(projection);
        s
    }

    pub fn set_projection(&mut self, p: Projection) {
        self.projection = p;
        match p {
            Projection::Equirect360 => {
                self.hfov = 360.0;
                self.vfov = 180.0;
            }
            Projection::Equirect180 => {
                self.hfov = 180.0;
                self.vfov = 180.0;
            }
            Projection::Cubemap => {
                self.cube_order = "rludfb".into();
                self.cube_rot = "000000".into();
                self.cube_cols = 3;
                self.cube_rows = 2;
            }
            Projection::Eac => {
                // layout YouTube EAC (come ffmpeg: prepare_eac_in)
                self.cube_order = "lfrdbu".into();
                self.cube_rot = "000313".into();
                self.cube_cols = 3;
                self.cube_rows = 2;
            }
            Projection::Fisheye180 => self.fisheye_fov = 180.0,
            Projection::Flat => {}
        }
    }

    pub fn is_spherical(&self) -> bool {
        self.projection != Projection::Flat
    }
}

/// Orientamento e zoom della camera virtuale.
#[derive(Clone, Debug)]
pub struct View {
    pub yaw: f32,   // rad, positivo = guarda a destra
    pub pitch: f32, // rad, positivo = guarda in su
    pub roll: f32,
    pub fov: f32, // gradi verticali
    pub mode: ViewMode,
    pub vel_yaw: f32,
    pub vel_pitch: f32,
    /// spostamento accumulato dal trascinamento dall'ultimo fotogramma (rad)
    pub acc_yaw: f32,
    pub acc_pitch: f32,
    pub dragging: bool,
    pub auto_rotate: f32, // rad/s
    pub zoom_flat: f32,
}

impl Default for View {
    fn default() -> Self {
        View {
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            fov: 90.0,
            mode: ViewMode::Rectilinear,
            vel_yaw: 0.0,
            vel_pitch: 0.0,
            acc_yaw: 0.0,
            acc_pitch: 0.0,
            dragging: false,
            auto_rotate: 0.0,
            zoom_flat: 1.0,
        }
    }
}

impl View {
    pub fn reset(&mut self) {
        *self = View { mode: self.mode, ..View::default() };
        self.fov = 90.0;
    }

    pub fn clamp(&mut self) {
        let lim = std::f32::consts::FRAC_PI_2;
        self.pitch = self.pitch.clamp(-lim, lim);
        let tau = std::f32::consts::TAU;
        self.yaw = (self.yaw + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
        self.fov = self.fov.clamp(15.0, self.mode.max_fov());
    }

    /// Trascinamento: dx,dy in pixel. Gradi per pixel proporzionali al fov.
    pub fn drag(&mut self, dx: f32, dy: f32, win_h: f32, invert: bool) {
        let k = if invert { -1.0 } else { 1.0 };
        let rad_per_px = (self.fov.min(120.0).to_radians()) / win_h.max(1.0);
        let (dyaw, dpitch) = (-dx * rad_per_px * k, dy * rad_per_px * k);
        self.yaw += dyaw;
        self.pitch += dpitch;
        self.acc_yaw += dyaw;
        self.acc_pitch += dpitch;
        self.clamp();
    }

    /// Avanza l'inerzia. Ritorna true se la vista si sta ancora muovendo.
    pub fn step(&mut self, dt: f32) -> bool {
        let mut moving = false;
        if self.dragging {
            // velocita' sul tempo reale tra fotogrammi (robusta anche se gli eventi arrivano a raffica)
            if self.acc_yaw == 0.0 && self.acc_pitch == 0.0 {
                self.vel_yaw *= 0.3;
                self.vel_pitch *= 0.3;
            } else if dt > 1e-4 {
                self.vel_yaw = self.vel_yaw * 0.4 + (self.acc_yaw / dt) * 0.6;
                self.vel_pitch = self.vel_pitch * 0.4 + (self.acc_pitch / dt) * 0.6;
            }
            let max_v = 6.0; // rad/s
            self.vel_yaw = self.vel_yaw.clamp(-max_v, max_v);
            self.vel_pitch = self.vel_pitch.clamp(-max_v, max_v);
            self.acc_yaw = 0.0;
            self.acc_pitch = 0.0;
        } else {
            self.acc_yaw = 0.0;
            self.acc_pitch = 0.0;
            if self.vel_yaw.abs() > 1e-3 || self.vel_pitch.abs() > 1e-3 {
                self.yaw += self.vel_yaw * dt;
                self.pitch += self.vel_pitch * dt;
                let decay = (-4.0 * dt).exp();
                self.vel_yaw *= decay;
                self.vel_pitch *= decay;
                if self.vel_yaw.abs() < 2e-3 {
                    self.vel_yaw = 0.0;
                }
                if self.vel_pitch.abs() < 2e-3 {
                    self.vel_pitch = 0.0;
                }
                moving = true;
            }
            if self.auto_rotate != 0.0 {
                self.yaw += self.auto_rotate * dt;
                moving = true;
            }
        }
        self.clamp();
        moving
    }

    fn matrix(&self) -> [f32; 9] {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let f = [sy * cp, sp, -cy * cp];
        let r0 = [cy, 0.0, sy];
        // u = r x f
        let u0 = [
            r0[1] * f[2] - r0[2] * f[1],
            r0[2] * f[0] - r0[0] * f[2],
            r0[0] * f[1] - r0[1] * f[0],
        ];
        let (sr, cr) = self.roll.sin_cos();
        let r = [r0[0] * cr + u0[0] * sr, r0[1] * cr + u0[1] * sr, r0[2] * cr + u0[2] * sr];
        let u = [u0[0] * cr - r0[0] * sr, u0[1] * cr - r0[1] * sr, u0[2] * cr - r0[2] * sr];
        // colonne: destra, su, -avanti
        [r[0], r[1], r[2], u[0], u[1], u[2], -f[0], -f[1], -f[2]]
    }
}

/// Texture + FBO in cui mpv scrive il fotogramma decodificato.
pub struct VideoTarget {
    pub fbo: glow::Framebuffer,
    pub tex: glow::Texture,
    pub w: i32,
    pub h: i32,
    pub mips_on: bool,
    pub mips_valid: bool,
}

pub struct Projector {
    gl: Arc<glow::Context>,
    prog: glow::Program,
    vao: glow::VertexArray,
    pub target: Option<VideoTarget>,
    pub max_tex: i32,
    loc: Locs,
}

struct Locs {
    tex: Option<glow::UniformLocation>,
    texsize: Option<glow::UniformLocation>,
    rot: Option<glow::UniformLocation>,
    fovy: Option<glow::UniformLocation>,
    aspect: Option<glow::UniformLocation>,
    view: Option<glow::UniformLocation>,
    proj: Option<glow::UniformLocation>,
    range: Option<glow::UniformLocation>,
    stereo: Option<glow::UniformLocation>,
    swap: Option<glow::UniformLocation>,
    out: Option<glow::UniformLocation>,
    eye: Option<glow::UniformLocation>,
    cols: Option<glow::UniformLocation>,
    rows: Option<glow::UniformLocation>,
    dir_slot: Option<glow::UniformLocation>,
    slot_rot: Option<glow::UniformLocation>,
    zoom: Option<glow::UniformLocation>,
}

pub struct DrawParams<'a> {
    pub src: &'a Source,
    pub view: &'a View,
    pub out: StereoOut,
    pub eye: i32,
    pub win: [u32; 2],
}

fn compile(gl: &glow::Context, kind: u32, src: &str) -> Result<glow::Shader> {
    unsafe {
        let sh = gl.create_shader(kind).map_err(|e| anyhow!(e))?;
        gl.shader_source(sh, src);
        gl.compile_shader(sh);
        if !gl.get_shader_compile_status(sh) {
            let log = gl.get_shader_info_log(sh);
            return Err(anyhow!("errore shader: {log}"));
        }
        Ok(sh)
    }
}

impl Projector {
    pub fn new(gl: Arc<glow::Context>) -> Result<Self> {
        unsafe {
            let vs = compile(&gl, glow::VERTEX_SHADER, VERT)?;
            let fs = compile(&gl, glow::FRAGMENT_SHADER, FRAG)?;
            let prog = gl.create_program().map_err(|e| anyhow!(e))?;
            gl.attach_shader(prog, vs);
            gl.attach_shader(prog, fs);
            gl.link_program(prog);
            if !gl.get_program_link_status(prog) {
                return Err(anyhow!("link shader: {}", gl.get_program_info_log(prog)));
            }
            gl.delete_shader(vs);
            gl.delete_shader(fs);
            let u = |n: &str| gl.get_uniform_location(prog, n);
            let loc = Locs {
                tex: u("u_tex"),
                texsize: u("u_texsize"),
                rot: u("u_rot"),
                fovy: u("u_fovy"),
                aspect: u("u_aspect"),
                view: u("u_view"),
                proj: u("u_proj"),
                range: u("u_range"),
                stereo: u("u_stereo"),
                swap: u("u_swap"),
                out: u("u_out"),
                eye: u("u_eye"),
                cols: u("u_cols"),
                rows: u("u_rows"),
                dir_slot: u("u_dir_slot"),
                slot_rot: u("u_slot_rot"),
                zoom: u("u_zoom"),
            };
            let vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            let max_tex = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE);
            Ok(Projector { gl, prog, vao, target: None, max_tex, loc })
        }
    }

    /// (Ri)crea la texture video. Se il video supera il limite della GPU viene ridotto in proporzione.
    pub fn ensure_target(&mut self, w: i32, h: i32) -> (i32, i32, bool) {
        let (mut w, mut h) = (w.max(2), h.max(2));
        if w > self.max_tex || h > self.max_tex {
            let s = (self.max_tex as f32 / w as f32).min(self.max_tex as f32 / h as f32);
            w = (w as f32 * s) as i32;
            h = (h as f32 * s) as i32;
        }
        if let Some(t) = &self.target {
            if t.w == w && t.h == h {
                return (w, h, false);
            }
        }
        self.free_target();
        let gl = &self.gl;
        unsafe {
            let tex = gl.create_texture().unwrap();
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            let fbo = gl.create_framebuffer().unwrap();
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.target = Some(VideoTarget { fbo, tex, w, h, mips_on: false, mips_valid: false });
        }
        (w, h, true)
    }

    pub fn free_target(&mut self) {
        if let Some(t) = self.target.take() {
            unsafe {
                self.gl.delete_framebuffer(t.fbo);
                self.gl.delete_texture(t.tex);
            }
        }
    }

    /// Decide se servono i mipmap (minificazione > ~1 texel/pixel) con isteresi.
    fn want_mips(&self, p: &DrawParams) -> bool {
        let Some(t) = &self.target else { return false };
        let win_h = p.win[1].max(1) as f32;
        let es_w = t.w as f32 * if p.src.stereo == Stereo::SideBySide { 0.5 } else { 1.0 };
        let es_h = t.h as f32 * if p.src.stereo == Stereo::TopBottom { 0.5 } else { 1.0 };
        let tpr = match p.src.projection {
            Projection::Equirect360 | Projection::Equirect180 => es_w / p.src.hfov.to_radians(),
            Projection::Cubemap => es_w / p.src.cube_cols as f32,
            Projection::Eac => es_w / p.src.cube_cols as f32 * 0.64,
            Projection::Fisheye180 => es_w.min(es_h) / p.src.fisheye_fov.to_radians(),
            Projection::Flat => return es_h > win_h * 1.2,
        };
        let rad_per_px = p.view.fov.to_radians() / win_h;
        let ratio = tpr * rad_per_px;
        if t.mips_on { ratio > 0.9 } else { ratio > 1.15 }
    }

    /// Da chiamare subito dopo che mpv ha scritto un nuovo fotogramma nel FBO.
    pub fn frame_updated(&mut self) {
        if let Some(t) = &mut self.target {
            t.mips_valid = false;
        }
    }

    pub fn draw(&mut self, p: &DrawParams) {
        let mips = self.want_mips(p);
        let gl = &self.gl;
        let Some(t) = &mut self.target else { return };
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(t.tex));
            if mips != t.mips_on {
                let f = if mips { glow::LINEAR_MIPMAP_LINEAR } else { glow::LINEAR };
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, f as i32);
                t.mips_on = mips;
                t.mips_valid = false;
            }
            if t.mips_on && !t.mips_valid {
                gl.generate_mipmap(glow::TEXTURE_2D);
                t.mips_valid = true;
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.viewport(0, 0, p.win[0] as i32, p.win[1] as i32);
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::SCISSOR_TEST);
            gl.use_program(Some(self.prog));
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);

            let l = &self.loc;
            let src = p.src;
            gl.uniform_1_i32(l.tex.as_ref(), 0);
            gl.uniform_2_f32(l.texsize.as_ref(), t.w as f32, t.h as f32);
            gl.uniform_matrix_3_f32_slice(l.rot.as_ref(), false, &p.view.matrix());
            gl.uniform_1_f32(l.fovy.as_ref(), p.view.fov.to_radians());
            let aspect = p.win[0] as f32 / p.win[1].max(1) as f32;
            gl.uniform_1_f32(l.aspect.as_ref(), aspect);
            let view_id = if src.projection == Projection::Flat {
                3
            } else {
                match p.view.mode {
                    ViewMode::Rectilinear => 0,
                    ViewMode::LittlePlanet => 1,
                    ViewMode::Fisheye => 2,
                }
            };
            gl.uniform_1_i32(l.view.as_ref(), view_id);
            let proj_id = match src.projection {
                Projection::Equirect360 | Projection::Equirect180 => 0,
                Projection::Cubemap => 1,
                Projection::Eac => 2,
                Projection::Fisheye180 => 3,
                Projection::Flat => 4,
            };
            gl.uniform_1_i32(l.proj.as_ref(), proj_id);
            let range = if src.projection == Projection::Fisheye180 {
                [src.fisheye_fov.to_radians(), 0.0]
            } else {
                [src.hfov.to_radians(), src.vfov.to_radians()]
            };
            gl.uniform_2_f32(l.range.as_ref(), range[0], range[1]);
            gl.uniform_1_i32(
                l.stereo.as_ref(),
                match src.stereo {
                    Stereo::Mono => 0,
                    Stereo::TopBottom => 1,
                    Stereo::SideBySide => 2,
                },
            );
            gl.uniform_1_i32(l.swap.as_ref(), src.swap_eyes as i32);
            gl.uniform_1_i32(
                l.out.as_ref(),
                match p.out {
                    StereoOut::Single => 0,
                    StereoOut::Anaglyph => 1,
                    StereoOut::Split => 2,
                },
            );
            gl.uniform_1_i32(l.eye.as_ref(), p.eye);
            gl.uniform_1_i32(l.cols.as_ref(), src.cube_cols);
            gl.uniform_1_i32(l.rows.as_ref(), src.cube_rows);
            let (dir_slot, slot_rot) = cube_tables(&src.cube_order, &src.cube_rot);
            gl.uniform_1_i32_slice(l.dir_slot.as_ref(), &dir_slot);
            gl.uniform_1_i32_slice(l.slot_rot.as_ref(), &slot_rot);
            gl.uniform_1_f32(l.zoom.as_ref(), p.view.zoom_flat);

            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);
            gl.use_program(None);
        }
    }
}

/// Converte "rludfb"/"000000" nelle tabelle direzione->slot e slot->rotazione (come v360 di ffmpeg).
pub fn cube_tables(order: &str, rot: &str) -> ([i32; 6], [i32; 6]) {
    let mut dir_slot = [0i32; 6];
    let mut slot_rot = [0i32; 6];
    for (slot, c) in order.chars().take(6).enumerate() {
        let d = match c {
            'r' => 0,
            'l' => 1,
            'u' => 2,
            'd' => 3,
            'f' => 4,
            'b' => 5,
            _ => 0,
        };
        dir_slot[d] = slot as i32;
    }
    for (slot, c) in rot.chars().take(6).enumerate() {
        slot_rot[slot] = c.to_digit(10).unwrap_or(0).min(3) as i32;
    }
    (dir_slot, slot_rot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eac_tables_match_ffmpeg() {
        let s = Source::new(Projection::Eac, Stereo::Mono);
        let (dir_slot, slot_rot) = cube_tables(&s.cube_order, &s.cube_rot);
        // ffmpeg prepare_eac_in: RIGHT->TOP_RIGHT(2) LEFT->TOP_LEFT(0) UP->BOTTOM_RIGHT(5)
        // DOWN->BOTTOM_LEFT(3) FRONT->TOP_MIDDLE(1) BACK->BOTTOM_MIDDLE(4)
        assert_eq!(dir_slot, [2, 0, 5, 3, 1, 4]);
        // rotazioni 0,0,0,270,90,270 -> 0,0,0,3,1,3
        assert_eq!(slot_rot, [0, 0, 0, 3, 1, 3]);
    }

    #[test]
    fn view_clamps() {
        let mut v = View::default();
        v.pitch = 10.0;
        v.fov = 500.0;
        v.clamp();
        assert!(v.pitch <= std::f32::consts::FRAC_PI_2 + 1e-6);
        assert!(v.fov <= 140.0);
    }
}
