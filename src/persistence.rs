use anyhow::{Context, Result};
use std::fs::{File, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const PRIVATE_FILE_MODE: u32 = 0o600;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// 使用唯一临时文件、文件 fsync、rename 和目录 fsync 原子更新明文凭据文件。
pub async fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let path = path.to_path_buf();
    let bytes = bytes.to_vec();
    tokio::task::spawn_blocking(move || atomic_write_private_blocking(&path, &bytes))
        .await
        .context("private file writer task failed")?
}

fn atomic_write_private_blocking(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("private file path has no parent")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("failed to create {}", parent.display()))?;
    let temp_path = unique_temp_path(path);
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(PRIVATE_FILE_MODE);
        let mut file = options
            .open(&temp_path)
            .with_context(|| format!("failed to create {}", temp_path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("failed to write {}", temp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to fsync {}", temp_path.display()))?;
        std::fs::rename(&temp_path, path)
            .with_context(|| format!("failed to replace {}", path.display()))?;
        std::fs::set_permissions(path, Permissions::from_mode(PRIVATE_FILE_MODE))
            .with_context(|| format!("failed to chmod {}", path.display()))?;
        File::open(parent)
            .with_context(|| format!("failed to open {}", parent.display()))?
            .sync_all()
            .with_context(|| format!("failed to fsync {}", parent.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

fn unique_temp_path(path: &Path) -> PathBuf {
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state");
    path.with_file_name(format!(".{name}.tmp.{}.{sequence}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn private_writes_are_atomic_and_mode_0600() {
        let dir = std::env::temp_dir().join(format!(
            "wlan0-bootstrap-persistence-{}",
            std::process::id()
        ));
        let path = dir.join("networks.toml");
        let _ = std::fs::remove_dir_all(&dir);
        atomic_write_private(&path, b"new").await.expect("write");
        assert_eq!(std::fs::read(&path).expect("read"), b"new");
        assert_eq!(
            std::fs::metadata(&path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(std::fs::read_dir(&dir).expect("dir").all(|entry| {
            !entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .contains(".tmp.")
        }));
        let _ = std::fs::remove_dir_all(dir);
    }
}
