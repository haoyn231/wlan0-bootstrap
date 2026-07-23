use std::fs;
use std::path::Path;

const TOKEN_LEN: usize = 32;
const TOKEN_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// 从持久化文件加载 upload token，不存在或损坏时生成新 token 并写入。
/// token 格式：32 字节 ASCII 字母数字，由 xorshift64 PRNG 生成。
/// 路径通常为 /userdata/wlan0-bootstrap/upload-token，属于独立持久化分区，
/// 重启后保持不变，确保 URL 中的 token 参数对同一设备稳定有效。
pub fn load_or_create(path: &Path) -> std::io::Result<String> {
    if let Ok(existing) = fs::read_to_string(path) {
        let t = existing.trim().to_string();
        if t.len() == TOKEN_LEN && t.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Ok(t);
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let token = generate();
    crate::persistence::write_private(path, token.as_bytes())?;
    Ok(token)
}

/// xorshift64 PRNG，以纳秒时间戳和 PID 作为种子。
/// 不用于密码学，仅用于生成设备唯一的不可预测标识符。
fn generate() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let pid = std::process::id() as u64;
    let mut state: u64 = nanos
        .wrapping_mul(0x9E3779B97F4A7C15)
        .wrapping_add(pid)
        .wrapping_add(0xDEADBEEF);
    if state == 0 {
        state = 0xCAFEBABE;
    }
    let mut out = String::with_capacity(TOKEN_LEN);
    for _ in 0..TOKEN_LEN {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let idx = (state as usize) % TOKEN_CHARS.len();
        out.push(TOKEN_CHARS[idx] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_persists_token() {
        let dir = std::env::temp_dir().join(format!("upload-token-test-{}", std::process::id()));
        let path = dir.join("upload-token");
        let _ = fs::remove_dir_all(&dir);
        let t1 = load_or_create(&path).unwrap();
        assert_eq!(t1.len(), TOKEN_LEN);
        assert!(t1.chars().all(|c| c.is_ascii_alphanumeric()));
        let t2 = load_or_create(&path).unwrap();
        assert_eq!(t1, t2);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn regenerates_on_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("upload-token-test2-{}", std::process::id()));
        let path = dir.join("upload-token");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, "short").unwrap();
        let t = load_or_create(&path).unwrap();
        assert_eq!(t.len(), TOKEN_LEN);
        assert!(t.chars().all(|c| c.is_ascii_alphanumeric()));
        fs::remove_dir_all(&dir).ok();
    }
}
