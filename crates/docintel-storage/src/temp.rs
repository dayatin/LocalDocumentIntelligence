//! RAII temporary working directory management inside app-private storage.

use std::fs;
use std::path::{Path, PathBuf};

use docintel_types::{DocIntelError, DocIntelResult};
use tempfile::TempDir;

/// Scoped RAII temporary workspace directory that deletes itself automatically on drop.
#[derive(Debug)]
pub struct ScopedTempDir {
    inner: TempDir,
}

impl ScopedTempDir {
    /// Returns the path of this temporary workspace directory.
    pub fn path(&self) -> &Path {
        self.inner.path()
    }

    /// Explicitly deletes the directory and returns any I/O error instead of swallowing on drop.
    pub fn close(self) -> DocIntelResult<()> {
        self.inner.close().map_err(|err| DocIntelError::IoFailure {
            code: format!("TEMP_CLOSE_{:?}", err.kind()),
        })
    }
}

/// Manages creation and startup recovery cleanup of scoped temporary workspaces.
#[derive(Debug, Clone)]
pub struct TempWorkspaceManager {
    root_dir: PathBuf,
}

impl TempWorkspaceManager {
    /// Initializes a temporary workspace manager rooted inside an app-private directory.
    pub fn new(root_dir: impl Into<PathBuf>) -> DocIntelResult<Self> {
        let root_dir = root_dir.into();
        fs::create_dir_all(&root_dir).map_err(|err| DocIntelError::IoFailure {
            code: format!("TEMP_ROOT_INIT_{:?}", err.kind()),
        })?;
        Ok(Self { root_dir })
    }

    /// Creates a new RAII-guarded workspace directory prefixed with a sanitized job tag.
    pub fn create_workspace(&self, job_tag: &str) -> DocIntelResult<ScopedTempDir> {
        let safe_prefix: String = job_tag
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .take(32)
            .collect();
        let prefix = if safe_prefix.is_empty() {
            "job_".to_string()
        } else {
            format!("{safe_prefix}_")
        };

        let inner = tempfile::Builder::new()
            .prefix(&prefix)
            .tempdir_in(&self.root_dir)
            .map_err(|err| DocIntelError::IoFailure {
                code: format!("TEMP_CREATE_{:?}", err.kind()),
            })?;

        Ok(ScopedTempDir { inner })
    }

    /// Purges leftover temporary files/directories from interrupted prior sessions.
    pub fn purge_stale(&self) -> DocIntelResult<usize> {
        if !self.root_dir.exists() {
            return Ok(0);
        }
        let mut removed = 0_usize;
        let entries = fs::read_dir(&self.root_dir).map_err(|err| DocIntelError::IoFailure {
            code: format!("TEMP_LIST_{:?}", err.kind()),
        })?;
        for entry_res in entries {
            let entry = entry_res.map_err(|err| DocIntelError::IoFailure {
                code: format!("TEMP_ENTRY_{:?}", err.kind()),
            })?;
            let path = entry.path();
            if path.is_dir() {
                fs::remove_dir_all(&path).map_err(|err| DocIntelError::IoFailure {
                    code: format!("TEMP_PURGE_DIR_{:?}", err.kind()),
                })?;
            } else {
                fs::remove_file(&path).map_err(|err| DocIntelError::IoFailure {
                    code: format!("TEMP_PURGE_FILE_{:?}", err.kind()),
                })?;
            }
            removed += 1;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raii_temp_workspace_cleans_up_on_drop_and_purges_stale_entries() {
        let base = TempDir::new();
        assert!(base.is_ok());
        let Ok(base) = base else {
            return;
        };

        let manager = TempWorkspaceManager::new(base.path().join("tmp_root"));
        assert!(manager.is_ok());
        let Ok(manager) = manager else {
            return;
        };

        let ws_path: PathBuf;
        {
            let ws = manager.create_workspace("ocr/job:1");
            assert!(ws.is_ok());
            let Ok(ws) = ws else {
                return;
            };
            ws_path = ws.path().to_path_buf();
            assert!(ws_path.exists());
            assert!(fs::write(ws_path.join("page_1.rgba"), b"pixels").is_ok());
        }
        // Dropped -> automatically deleted
        assert!(!ws_path.exists());

        // Simulate stale leftover directory and file from crash
        assert!(fs::create_dir_all(base.path().join("tmp_root/stale_dir")).is_ok());
        assert!(fs::write(base.path().join("tmp_root/stale.tmp"), b"x").is_ok());
        assert_eq!(manager.purge_stale(), Ok(2));
        assert!(!base.path().join("tmp_root/stale_dir").exists());
        assert!(!base.path().join("tmp_root/stale.tmp").exists());
    }
}
