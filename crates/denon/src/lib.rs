//! Denon telnet control on port 23. Raw `command()` sends one line and
//! returns the lines received within a quiet window. `MasterVolume` reads and
//! sets `MV` with read-back verification (ported from audyssy/audyssy/denon.py;
//! Dirac's gain cache and the physical `MV` are independent on the X3800H).

use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

pub const PORT: u16 = 23;

#[derive(Debug, Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("timed out connecting")]
    Timeout,
    #[error("no MV reply")]
    NoVolume,
    #[error("invalid volume {0:?}; Denon MV is 2 or 3 digits (e.g. 50, 505)")]
    BadVolume(String),
    #[error("MV not applied: wanted {wanted}, receiver reports {actual}")]
    NotApplied { wanted: String, actual: String },
    #[error("no {prefix:?} reply to {query:?}; last reply {last:?}")]
    NoReply { query: String, prefix: String, last: Vec<String> },
}

/// One connection per command, as the receiver tolerates poorly kept-open sessions.
#[derive(Debug, Clone)]
pub struct Denon {
    pub host: String,
    pub port: u16,
    /// How long to wait for more reply bytes after the last ones.
    pub quiet: Duration,
    /// Upper bound on collecting a reply (the receiver also pushes events).
    pub max_wait: Duration,
}

impl Denon {
    pub fn new(host: impl Into<String>) -> Self {
        Self { host: host.into(), port: PORT, quiet: Duration::from_millis(400), max_wait: Duration::from_secs(3) }
    }

    /// Send `command` (without `\r`), return reply lines.
    pub async fn command(&self, command: &str) -> Result<Vec<String>, Error> {
        let mut s = timeout(Duration::from_secs(3), TcpStream::connect((self.host.as_str(), self.port)))
            .await
            .map_err(|_| Error::Timeout)??;
        s.write_all(format!("{command}\r").as_bytes()).await?;
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        // Stop after a quiet gap, or after `max_wait` even if events keep coming.
        let until = tokio::time::Instant::now() + self.max_wait;
        while let Ok(Ok(r)) = tokio::time::timeout_at(until, timeout(self.quiet, s.read(&mut buf))).await {
            let n = r?;
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n]);
        }
        Ok(String::from_utf8_lossy(&data).split('\r').filter(|l| !l.is_empty()).map(str::to_string).collect())
    }

    /// The reply line to `query` that starts with `prefix`. The receiver
    /// interleaves unsolicited status lines (e.g. `SSTTLSL 50`) into replies
    /// and sometimes returns only those, so this retries until the answer
    /// itself arrives (up to 6 tries).
    pub async fn query_line(&self, query: &str, prefix: &str) -> Result<String, Error> {
        let mut last = Vec::new();
        for _ in 0..6 {
            last = self.command(query).await?;
            if let Some(l) = last.iter().rev().find(|l| l.starts_with(prefix)) {
                return Ok(l.clone());
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Err(Error::NoReply { query: query.into(), prefix: prefix.into(), last })
    }

    /// Current `MV` value as the receiver writes it (e.g. "50", "505").
    /// Retries when the reply holds only unsolicited lines (see [`Self::query_line`]).
    pub async fn master_volume(&self) -> Result<String, Error> {
        for attempt in 0..6 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            let found = self.command("MV?").await?.into_iter().find_map(|l| {
                let v = l.strip_prefix("MV")?;
                valid_mv(v).then(|| v.to_string())
            });
            if let Some(v) = found {
                return Ok(v);
            }
        }
        Err(Error::NoVolume)
    }

    /// Set `MV` and confirm by read-back (up to 5 attempts, 200 ms apart).
    pub async fn set_master_volume_verified(&self, value: &str) -> Result<(), Error> {
        if !valid_mv(value) {
            return Err(Error::BadVolume(value.into()));
        }
        let mut actual = String::new();
        for _ in 0..5 {
            self.command(&format!("MV{value}")).await?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            actual = self.master_volume().await?;
            if actual == value {
                return Ok(());
            }
        }
        Err(Error::NotApplied { wanted: value.into(), actual })
    }
}

/// dB relative to reference (-80..=+18, 0.5 dB steps) to Denon `MV` text
/// (0 dB = "80", -13.5 dB = "665").
pub fn mv_from_db(db: f64) -> Option<String> {
    let abs = db + 80.0;
    if !(0.0..=98.0).contains(&abs) || (abs * 2.0).fract() != 0.0 {
        return None;
    }
    let whole = abs.trunc() as u32;
    Some(if abs.fract() != 0.0 { format!("{whole:02}5") } else { format!("{whole:02}") })
}

/// `MV` text the scale defines: "00".."98" (whole dB steps, 80 = 0 dB) or
/// three digits ending in 5 for half steps ("005".."975"). Other values
/// (e.g. "99", "985", "507") are rejected.
pub fn valid_mv(mv: &str) -> bool {
    if !mv.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match mv.len() {
        2 => mv.parse::<u32>().is_ok_and(|v| v <= 98),
        3 => mv.ends_with('5') && mv[..2].parse::<u32>().is_ok_and(|v| v <= 97),
        _ => false,
    }
}

/// Inverse of [`mv_from_db`]; `None` unless [`valid_mv`].
pub fn db_from_mv(mv: &str) -> Option<f64> {
    if !valid_mv(mv) {
        return None;
    }
    let v: f64 = if mv.len() == 2 { mv.parse().ok()? } else { mv.parse::<f64>().ok()? / 10.0 };
    Some(v - 80.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_text() {
        assert_eq!(mv_from_db(0.0).as_deref(), Some("80"));
        assert_eq!(mv_from_db(-13.5).as_deref(), Some("665"));
        assert_eq!(mv_from_db(-80.0).as_deref(), Some("00"));
        assert_eq!(mv_from_db(-60.0).as_deref(), Some("20"));
        assert_eq!(mv_from_db(-0.25), None);
        assert_eq!(db_from_mv("665"), Some(-13.5));
        assert_eq!(db_from_mv("20"), Some(-60.0));
        for bad in ["99", "985", "507", "nan", "+5", "-1", "1", "1234"] {
            assert_eq!(db_from_mv(bad), None, "{bad}");
        }
        assert_eq!(db_from_mv("975"), Some(17.5));
        assert_eq!(db_from_mv("98"), Some(18.0));
    }

    #[tokio::test]
    async fn verified_set_against_fake() {
        use std::sync::{Arc, Mutex};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(String::from("665")));
        let st = state.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = [0u8; 64];
                let n = s.read(&mut buf).await.unwrap();
                let cmd = String::from_utf8_lossy(&buf[..n]).trim_end_matches('\r').to_string();
                let reply = if cmd == "MV?" {
                    format!("MV{}\rMVMAX 98\r", st.lock().unwrap())
                } else if let Some(v) = cmd.strip_prefix("MV") {
                    *st.lock().unwrap() = v.to_string();
                    format!("MV{v}\r")
                } else {
                    String::new()
                };
                let _ = s.write_all(reply.as_bytes()).await;
            }
        });
        let d = Denon { host: "127.0.0.1".into(), port, quiet: Duration::from_millis(50), max_wait: Duration::from_secs(1) };
        assert_eq!(d.master_volume().await.unwrap(), "665");
        d.set_master_volume_verified("20").await.unwrap();
        assert_eq!(*state.lock().unwrap(), "20");
        assert!(matches!(d.set_master_volume_verified("2x").await, Err(Error::BadVolume(_))));
        assert!(matches!(d.set_master_volume_verified("99").await, Err(Error::BadVolume(_))));
    }
}
