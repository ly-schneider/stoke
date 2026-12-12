//! Presence for the app: while `stoke mcp` runs it writes the current Unix time in
//! milliseconds (ASCII digits, no newline) to `mcp.heartbeat` next to the database every
//! [`INTERVAL`], and removes the file on a clean exit. The app shows "Verbunden" while the
//! file exists and its value is younger than [`STALE_AFTER`].

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const INTERVAL: Duration = Duration::from_secs(15);
/// Three missed beats: the process died without cleaning up.
pub const STALE_AFTER: Duration = Duration::from_secs(45);

pub struct Heartbeat {
    path: PathBuf,
    last: Option<String>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl Heartbeat {
    pub fn new(path: PathBuf) -> Heartbeat {
        Heartbeat { path, last: None }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes `now` through a temporary file and a rename, so a reader never sees a half
    /// written value.
    pub fn beat(&mut self, now: i64) -> io::Result<()> {
        let value = now.to_string();
        let tmp = self.path.with_file_name(format!(
            "{}.{}.tmp",
            crate::paths::HEARTBEAT_FILE,
            std::process::id()
        ));
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(value.as_bytes())?;
        }
        fs::rename(&tmp, &self.path)?;
        self.last = Some(value);
        Ok(())
    }

    /// Removes the file unless another `stoke mcp` process has written to it since our last
    /// beat; that one is still running and keeps the app's "Verbunden".
    pub fn stop(&self) -> io::Result<()> {
        let Some(last) = &self.last else {
            return Ok(());
        };
        match fs::read_to_string(&self.path) {
            Ok(current) if current == *last => fs::remove_file(&self.path),
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// How the app reads the file: connected when it exists and is fresh.
pub fn is_fresh(path: &Path, now: i64) -> bool {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .is_some_and(|beat| {
            let age = now - beat;
            age >= -(STALE_AFTER.as_millis() as i64) && age <= STALE_AFTER.as_millis() as i64
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beats_and_cleans_up_only_its_own_value() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::paths::HEARTBEAT_FILE);
        let mut hb = Heartbeat::new(path.clone());
        hb.beat(1_000).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "1000");
        assert!(is_fresh(&path, 1_000 + 44_000));
        assert!(!is_fresh(&path, 1_000 + 46_000));

        fs::write(&path, "2000").unwrap();
        hb.stop().unwrap();
        assert!(path.exists(), "another process wrote since our beat");

        hb.beat(3_000).unwrap();
        hb.stop().unwrap();
        assert!(!path.exists());
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            0,
            "no temp files left"
        );
    }
}
