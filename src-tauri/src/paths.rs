use std::io;
use std::path::{Path, PathBuf};

/// Where the app keeps its files. The database and draft attachments are data; downloaded
/// attachments and logos are cache and may be purged by the system.
#[derive(Debug, Clone)]
pub struct Paths {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl Paths {
    pub fn new(data_dir: PathBuf, cache_dir: PathBuf) -> Self {
        Paths {
            data_dir,
            cache_dir,
        }
    }

    pub fn db(&self) -> PathBuf {
        self.data_dir.join("stoke.db")
    }

    /// Copies of files the user attached to drafts, one folder per draft.
    pub fn drafts(&self) -> PathBuf {
        self.data_dir.join("drafts")
    }

    /// Downloaded attachments and inline images; `stoke-att` serves only from here.
    pub fn attachments(&self) -> PathBuf {
        self.cache_dir.join("attachments")
    }

    pub fn logos(&self) -> PathBuf {
        self.cache_dir.join("logos")
    }

    /// `stoke mcp` touches this file while a client uses it; the app reads its age for
    /// `mcp.connected`.
    pub fn mcp_heartbeat(&self) -> PathBuf {
        self.data_dir.join("mcp.heartbeat")
    }

    pub fn create_all(&self) -> io::Result<()> {
        for dir in [
            self.data_dir.clone(),
            self.cache_dir.clone(),
            self.drafts(),
            self.attachments(),
            self.logos(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

/// True if `path` is an existing file inside `dir` (after resolving symlinks and `..`).
pub fn file_inside(path: &Path, dir: &Path) -> Option<PathBuf> {
    let file = path.canonicalize().ok()?;
    let dir = dir.canonicalize().ok()?;
    (file.starts_with(&dir) && file.is_file()).then_some(file)
}
