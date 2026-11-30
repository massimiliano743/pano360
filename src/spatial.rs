//! Audio ambisonico del primo ordine (AmbiX: ACN/SN3D, canali W,Y,Z,X) con rotazione in tempo reale.
//!
//! Decodifica stereo con due microfoni virtuali cardioidi a ±90° che seguono lo sguardo.
//! La catena di filtri e' fissa; durante la riproduzione vengono cambiati solo i guadagni
//! (`af-command`), quindi non ci sono interruzioni dell'audio.

use crate::player::Player;
use std::time::{Duration, Instant};

const LABEL: &str = "amb";

pub fn filter_spec() -> String {
    format!(
        "@{LABEL}:lavfi=[asplit=4[a0][a1][a2][a3];\
         [a0]pan=mono|c0=c0[w];\
         [a1]pan=mono|c0=c1,volume@ay=0.5:eval=frame[y];\
         [a2]pan=mono|c0=c3,volume@ax=0.0:eval=frame[x];\
         [a3]pan=mono|c0=c2,volume@az=0.0:eval=frame[z];\
         [w][y][x][z]amerge=inputs=4,pan=stereo|c0=0.5*c0+c1-c2+c3|c1=0.5*c0-c1+c2+c3]"
    )
}

#[derive(Default)]
pub struct Spatial {
    pub active: bool,
    last: (f32, f32),
    last_t: Option<Instant>,
}

impl Spatial {
    /// Attiva o disattiva il decoder in base al contenuto. Ritorna true se e' cambiato qualcosa.
    pub fn sync(&mut self, player: &Player, want: bool) -> bool {
        if want == self.active {
            return false;
        }
        self.active = want;
        self.last_t = None;
        player.set_af(&if want { filter_spec() } else { String::new() });
        true
    }

    /// Aggiorna i guadagni in base all'orientamento della testa (yaw>0 = guarda a destra).
    pub fn update(&mut self, player: &Player, yaw: f32, pitch: f32, head_tracked: bool) {
        if !self.active {
            return;
        }
        let (yaw, pitch) = if head_tracked { (yaw, pitch) } else { (0.0, 0.0) };
        let moved = (yaw - self.last.0).abs() > 0.004 || (pitch - self.last.1).abs() > 0.004;
        let due = self.last_t.map_or(true, |t| t.elapsed() > Duration::from_millis(15));
        if !(moved && due) && self.last_t.is_some() {
            return;
        }
        self.last = (yaw, pitch);
        self.last_t = Some(Instant::now());
        // AmbiX: angoli antiorari, quindi psi = -yaw
        let psi = -yaw;
        let (sp, cp) = pitch.sin_cos();
        let (spsi, cpsi) = psi.sin_cos();
        let ay = 0.5 * cp * cpsi;
        let ax = 0.5 * cp * spsi;
        let az = 0.5 * sp;
        player.af_command(LABEL, "volume", &format!("{ay:.4}"), "volume@ay");
        player.af_command(LABEL, "volume", &format!("{ax:.4}"), "volume@ax");
        player.af_command(LABEL, "volume", &format!("{az:.4}"), "volume@az");
    }
}
