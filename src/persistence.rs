use anyhow::{Context, Result};
use std::fs::Permissions;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use tokio::fs;

const PRIVATE_FILE_MODE: u32 = 0o600;

/// 原子更新持久文件，并确保新文件不会继承 Buildroot 上宽松的 umask。
pub async fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .await
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let temp_path = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&temp_path, bytes)
        .await
        .with_context(|| format!("failed to write {}", temp_path.display()))?;
    fs::set_permissions(&temp_path, Permissions::from_mode(PRIVATE_FILE_MODE))
        .await
        .with_context(|| format!("failed to set permissions on {}", temp_path.display()))?;
    fs::rename(&temp_path, path)
        .await
        .with_context(|| format!("failed to replace {}", path.display()))?;
    fs::set_permissions(path, Permissions::from_mode(PRIVATE_FILE_MODE))
        .await
        .with_context(|| format!("failed to set permissions on {}", path.display()))?;
    Ok(())
}

/// 同步写入小型私有文件，供启动时 token 初始化使用。
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options
        .write(true)
        .create(true)
        .truncate(true)
        .mode(PRIVATE_FILE_MODE);
    let mut file = options.open(path)?;
    file.set_permissions(Permissions::from_mode(PRIVATE_FILE_MODE))?;
    std::io::Write::write_all(&mut file, bytes)?;
    std::io::Write::flush(&mut file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn private_writes_force_mode_0600() {
        let dir = std::env::temp_dir().join(format!(
            "wlan0-bootstrap-private-write-test-{}",
            std::process::id()
        ));
        let path = dir.join("state.json");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, Permissions::from_mode(0o666)).unwrap();

        atomic_write_private(&path, b"new").await.unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            PRIVATE_FILE_MODE
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
