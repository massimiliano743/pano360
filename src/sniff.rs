//! Rilevamento automatico di proiezione e stereoscopia:
//! metadati MP4 (Spherical Video V1/V2, Apple), nome file e proporzioni.

use crate::gfx::{Projection, Source, Stereo};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

#[derive(Default, Debug, Clone)]
pub struct Meta {
    pub projection: Option<Projection>,
    pub stereo: Option<Stereo>,
    pub swap_eyes: bool,
    pub hfov: Option<f32>,
    pub vfov: Option<f32>,
    pub from_metadata: bool,
    pub ambisonic: bool,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// Legge il box `moov` di un MP4/MOV (anche se in fondo al file) e ne estrae i metadati sferici.
pub fn scan_mp4(path: &str) -> Meta {
    let mut m = Meta::default();
    let Ok(mut f) = File::open(path) else { return m };
    let Ok(len) = f.metadata().map(|m| m.len()) else { return m };
    let mut pos = 0u64;
    let mut moov: Option<Vec<u8>> = None;
    for _ in 0..64 {
        if pos + 8 > len || f.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut hdr = [0u8; 16];
        let n = f.read(&mut hdr).unwrap_or(0);
        if n < 8 {
            break;
        }
        let mut size = be32(&hdr[0..4]) as u64;
        let kind = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let mut head = 8u64;
        if size == 1 && n >= 16 {
            size = u64::from_be_bytes(hdr[8..16].try_into().unwrap());
            head = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < head {
            break;
        }
        if &kind == b"moov" && size - head <= 96 * 1024 * 1024 {
            let mut buf = vec![0u8; (size - head) as usize];
            if f.seek(SeekFrom::Start(pos + head)).is_ok() && f.read_exact(&mut buf).is_ok() {
                moov = Some(buf);
            }
            break;
        }
        pos += size;
    }
    let Some(b) = moov else { return m };

    if find(&b, b"SA3D").is_some() {
        m.ambisonic = true;
    }
    // Spherical Video V2: st3d (stereo) e proj/prji/equi/cbmp
    if let Some(i) = find(&b, b"st3d") {
        if i + 9 <= b.len() {
            match b[i + 8] {
                1 => m.stereo = Some(Stereo::TopBottom),
                2 => m.stereo = Some(Stereo::SideBySide),
                0 => m.stereo = Some(Stereo::Mono),
                _ => {}
            }
            m.from_metadata = true;
        }
    }
    if let Some(i) = find(&b, b"equi") {
        if i + 24 <= b.len() {
            let top = be32(&b[i + 8..]) as f64 / 4294967296.0;
            let bot = be32(&b[i + 12..]) as f64 / 4294967296.0;
            let left = be32(&b[i + 16..]) as f64 / 4294967296.0;
            let right = be32(&b[i + 20..]) as f64 / 4294967296.0;
            let h = (360.0 * (1.0 - left - right)) as f32;
            let v = (180.0 * (1.0 - top - bot)) as f32;
            if (20.0..=360.5).contains(&h) && (20.0..=180.5).contains(&v) {
                m.hfov = Some(h);
                m.vfov = Some(v);
                m.projection = Some(if h <= 200.0 { Projection::Equirect180 } else { Projection::Equirect360 });
                m.from_metadata = true;
            }
        }
    }
    if find(&b, b"cbmp").is_some() {
        m.projection = Some(Projection::Cubemap);
        m.from_metadata = true;
    }
    // Apple immersive: prji = proiezione
    if let Some(i) = find(&b, b"prji") {
        if i + 12 <= b.len() {
            match &b[i + 8..i + 12] {
                b"equi" => m.projection = Some(Projection::Equirect360),
                b"hequ" => m.projection = Some(Projection::Equirect180),
                b"fish" => m.projection = Some(Projection::Fisheye180),
                b"rect" => m.projection = Some(Projection::Flat),
                _ => {}
            }
            m.from_metadata = true;
        }
    }
    // Spherical Video V1 (XML Google)
    if let Some(i) = find(&b, b"<rdf:SphericalVideo") {
        let end = (i + 2048).min(b.len());
        let xml = String::from_utf8_lossy(&b[i..end]).to_lowercase();
        if xml.contains("projectiontype>equirectangular") && m.projection.is_none() {
            m.projection = Some(Projection::Equirect360);
        }
        if xml.contains("stereomode>top-bottom") {
            m.stereo = Some(Stereo::TopBottom);
        } else if xml.contains("stereomode>left-right") {
            m.stereo = Some(Stereo::SideBySide);
        }
        m.from_metadata = true;
    }
    m
}

fn tokens(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// Indizi dal nome file/URL.
pub fn from_name(name: &str) -> Meta {
    let t = tokens(name);
    let has = |k: &str| t.iter().any(|x| x == k);
    let mut m = Meta::default();
    if has("vr180") || has("180") || has("180x180") || has("180sbs") || has("180lr") || has("180tb") {
        m.projection = Some(Projection::Equirect180);
    } else if has("eac") {
        m.projection = Some(Projection::Eac);
    } else if has("cubemap") || has("cube") {
        m.projection = Some(Projection::Cubemap);
    } else if has("fisheye") {
        m.projection = Some(Projection::Fisheye180);
    } else if has("360") || has("equirect") || has("equirectangular") || has("spherical") {
        m.projection = Some(Projection::Equirect360);
    }
    if has("tb") || has("ou") || has("topbottom") || has("overunder") || has("180tb") {
        m.stereo = Some(Stereo::TopBottom);
    } else if has("sbs") || has("lr") || has("sidebyside") || has("180sbs") || has("180lr") {
        m.stereo = Some(Stereo::SideBySide);
    } else if has("mono") {
        m.stereo = Some(Stereo::Mono);
    }
    if has("rl") || has("bt") {
        m.swap_eyes = true;
        if has("bt") && m.stereo.is_none() {
            m.stereo = Some(Stereo::TopBottom);
        }
        if has("rl") && m.stereo.is_none() {
            m.stereo = Some(Stereo::SideBySide);
        }
    }
    m
}

/// Combina metadati > nome file > proporzioni.
pub struct Detected {
    pub src: Source,
    pub why: &'static str,
    pub ambisonic: bool,
}

pub fn detect(path: &str, vw: i64, vh: i64) -> Detected {
    let is_url = path.contains("://");
    let mut meta = if !is_url { scan_mp4(path) } else { Meta::default() };
    let mut why = if meta.from_metadata { "metadati del file" } else { "" };
    let named = from_name(path);
    if meta.projection.is_none() && named.projection.is_some() {
        meta.projection = named.projection;
        why = "nome del file";
    }
    if meta.stereo.is_none() && named.stereo.is_some() {
        meta.stereo = named.stereo;
        if why.is_empty() {
            why = "nome del file";
        }
    }
    meta.swap_eyes |= named.swap_eyes;

    let ar = if vh > 0 { vw as f32 / vh as f32 } else { 2.0 };
    let proj = meta.projection.unwrap_or_else(|| {
        why = if why.is_empty() { "proporzioni" } else { why };
        if (ar - 2.0).abs() < 0.08 {
            Projection::Equirect360
        } else if (ar - 1.0).abs() < 0.08 {
            Projection::Equirect360 // 360 stereo sopra/sotto tipico 1:1
        } else if (ar - 1.5).abs() < 0.06 {
            Projection::Eac
        } else {
            Projection::Flat
        }
    });
    let stereo = meta.stereo.unwrap_or_else(|| {
        if proj == Projection::Equirect360 && (ar - 1.0).abs() < 0.08 {
            Stereo::TopBottom
        } else if proj == Projection::Equirect180 && ar > 1.8 {
            Stereo::SideBySide
        } else if proj == Projection::Flat && ar > 3.0 {
            Stereo::SideBySide
        } else {
            Stereo::Mono
        }
    });
    let mut src = Source::new(proj, stereo);
    src.swap_eyes = meta.swap_eyes;
    if let (Some(h), Some(v)) = (meta.hfov, meta.vfov) {
        src.hfov = h;
        src.vfov = v;
    }
    Detected { src, why: if why.is_empty() { "predefinito" } else { why }, ambisonic: meta.ambisonic }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn mp4_with(moov_payload: &[u8]) -> std::path::PathBuf {
        let mut v = Vec::new();
        // ftyp
        v.extend_from_slice(&16u32.to_be_bytes());
        v.extend_from_slice(b"ftypisom\0\0\0\0");
        // mdat finto (4 byte)
        v.extend_from_slice(&12u32.to_be_bytes());
        v.extend_from_slice(b"mdat\0\0\0\0");
        // moov in fondo
        v.extend_from_slice(&((moov_payload.len() + 8) as u32).to_be_bytes());
        v.extend_from_slice(b"moov");
        v.extend_from_slice(moov_payload);
        let p = std::env::temp_dir().join(format!("pano360_test_{}_{}.mp4", std::process::id(), moov_payload.len()));
        std::fs::File::create(&p).unwrap().write_all(&v).unwrap();
        p
    }

    #[test]
    fn reads_st3d_and_equi_vr180() {
        let mut m = Vec::new();
        // st3d: size, type, version/flags, stereo_mode=2 (left-right)
        m.extend_from_slice(&13u32.to_be_bytes());
        m.extend_from_slice(b"st3d");
        m.extend_from_slice(&[0, 0, 0, 0, 2]);
        // equi: bounds top,bottom=0, left,right=0.25
        m.extend_from_slice(&28u32.to_be_bytes());
        m.extend_from_slice(b"equi");
        m.extend_from_slice(&[0, 0, 0, 0]);
        m.extend_from_slice(&0u32.to_be_bytes());
        m.extend_from_slice(&0u32.to_be_bytes());
        m.extend_from_slice(&0x4000_0000u32.to_be_bytes());
        m.extend_from_slice(&0x4000_0000u32.to_be_bytes());
        let p = mp4_with(&m);
        let meta = scan_mp4(p.to_str().unwrap());
        let _ = std::fs::remove_file(p);
        assert_eq!(meta.stereo, Some(Stereo::SideBySide));
        assert_eq!(meta.projection, Some(Projection::Equirect180));
        assert!((meta.hfov.unwrap() - 180.0).abs() < 0.1);
    }

    #[test]
    fn reads_full_equirect_and_ambisonic_flag() {
        let mut m = Vec::new();
        m.extend_from_slice(&13u32.to_be_bytes());
        m.extend_from_slice(b"st3d");
        m.extend_from_slice(&[0, 0, 0, 0, 1]);
        m.extend_from_slice(&28u32.to_be_bytes());
        m.extend_from_slice(b"equi");
        m.extend_from_slice(&[0u8; 20]);
        m.extend_from_slice(&12u32.to_be_bytes());
        m.extend_from_slice(b"SA3D");
        let p = mp4_with(&m);
        let meta = scan_mp4(p.to_str().unwrap());
        let _ = std::fs::remove_file(p);
        assert_eq!(meta.stereo, Some(Stereo::TopBottom));
        assert_eq!(meta.projection, Some(Projection::Equirect360));
        assert!(meta.ambisonic);
    }

    #[test]
    fn filename_hints() {
        let m = from_name("/video/Holiday_VR180_SBS.mp4");
        assert_eq!(m.projection, Some(Projection::Equirect180));
        assert_eq!(m.stereo, Some(Stereo::SideBySide));
        let m = from_name("clip_360_TB.mp4");
        assert_eq!(m.projection, Some(Projection::Equirect360));
        assert_eq!(m.stereo, Some(Stereo::TopBottom));
    }

    #[test]
    fn aspect_heuristics() {
        let d = detect("nofile.mp4", 7680, 3840);
        assert_eq!(d.src.projection, Projection::Equirect360);
        assert_eq!(d.src.stereo, Stereo::Mono);
        let d = detect("nofile.mp4", 1920, 1080);
        assert_eq!(d.src.projection, Projection::Flat);
    }
}
