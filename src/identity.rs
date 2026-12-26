//! 稳定的设备 UUID（首次生成后保存在数据目录，后续保持不变）。
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn load_or_create_uuid(path: &Path) -> String {
    if let Ok(text) = fs::read_to_string(path) {
        let id = text.trim().to_ascii_lowercase();
        if id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            return id;
        }
    }
    let id = generate_uuid();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(e) = fs::write(path, &id) {
        crate::logging::warn(&format!("写入设备 UUID 失败：{}", e));
    }
    id
}

fn generate_uuid() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let host = std::env::var("COMPUTERNAME").unwrap_or_default();
    let mut h1 = DefaultHasher::new();
    (nanos, count, &host).hash(&mut h1);
    let a = h1.finish();
    let mut h2 = DefaultHasher::new();
    (a, nanos.rotate_left(17), std::process::id()).hash(&mut h2);
    let b = h2.finish();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a.to_be_bytes());
    bytes[8..].copy_from_slice(&b.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // RFC 4122 variant
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

pub fn _unused_io(_e: io::Error) {}
