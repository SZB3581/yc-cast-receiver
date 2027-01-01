//! 离线授权与免费试用。
//!
//! 与 `D:\红果短剧\授权码计算器` / 《自动化充值软件》保持完全一致的授权体系：
//!   · 授权码格式：`ACPAY1.<payload_b64url>.<signature_b64url>`
//!   · payload 明文：`<归一化机器码>|<YYYYMMDD 到期日>`
//!   · 签名算法：RSA-2048 PKCS#1 v1.5 + SHA-256（计算器私钥签发，本模块只内置公钥验签）
//!   · 机器码：`SHA-256("MachineGuid|系统盘卷序列号|计算机名|CPU标识")` 前 20 位大写十六进制，5 位一组
//!   · 免费试用：首次安装/首次运行起 7 天；到期或授权失效后必须重新授权才能继续使用
//!   · 本地授权记录 `license.dat` 使用 Windows DPAPI 加密（绑定当前 Windows 用户），
//!     并在默认数据目录场景下把首次运行时间镜像到 HKCU\Software\YCCastReceiver\InstallStamp
//!     以降低“删除文件重置试用”的可行性；同时用单调递增的 last_run 抑制回拨系统时间。
use crate::util::{APP_NAME, APP_VERSION};
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AOrd};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const TRIAL_DAYS: i64 = 7;
pub const LICENSE_PREFIX: &str = "ACPAY1";
pub const SUPPORT_EMAIL: &str = "358167337@qq.com";
pub const SUPPORT_PROVIDER: &str = "Work Buddy 服务提供方";
pub const LICENSE_FILE_NAME: &str = "license.dat";
const REG_PATH: &str = "Software\\YCCastReceiver";
const REG_VALUE: &str = "InstallStamp";

/// 与 `D:\红果短剧\授权码计算器\license_privkey.py` 配对的 RSA-2048 公钥模数（仅公钥，无私钥）。
const PUB_N_HEX: &str = concat!(
    "B33A22F73D755EAA646FA52354BC1540D923197CDCAEA97FB28B04B3D45011C0",
    "1A489C2A58B279BBAC722C19197A2B884B97B878EAE316B0CFFE0275C0C90AF6",
    "B0E2EC33B511CE805CBE08538E25A2FA1D57B1F0C529678FE20CCA0C797A5FC2",
    "76A9518344B602EEABCA78881F4ADEBE56659AA5EBAF38BB0BC3FADA973B2F69",
    "3F2B03CE31CE53A0348FE7473A3235E0138F4CD5EE4CB33BDACAF5618E92EA53",
    "303ACB280CA9BA88D20F789D0E43C7078B805E26138F3929D889810394FC5A32",
    "064B8CC3F85DB5EA6E21ED17781387ACDF841807529EB6AB4C732B097690D067",
    "B053A414EB79B56B008CC570C5BD434F9D9119605565683F8C6EF2FFDA51F335",
);
const PUB_E: u32 = 65537;

// ---------------------------------------------------------------------------
// SHA-256（纯 Rust，无第三方依赖）
// ---------------------------------------------------------------------------
const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K256[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

// ---------------------------------------------------------------------------
// Base64URL（无填充）
// ---------------------------------------------------------------------------
const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64url_encode(raw: &[u8]) -> String {
    let mut out = String::with_capacity((raw.len() + 2) / 3 * 4);
    for chunk in raw.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(n & 63) as usize] as char);
        }
    }
    out
}

fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut vals: Vec<u8> = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let v = match ch {
            'A'..='Z' => ch as u8 - b'A',
            'a'..='z' => ch as u8 - b'a' + 26,
            '0'..='9' => ch as u8 - b'0' + 52,
            '-' => 62,
            '_' => 63,
            '=' => continue,
            _ => return None,
        };
        vals.push(v);
    }
    let rem = vals.len() % 4;
    if rem == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(vals.len() / 4 * 3 + 3);
    let mut i = 0;
    while i + 4 <= vals.len() {
        let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12) | ((vals[i + 2] as u32) << 6) | vals[i + 3] as u32;
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        i += 4;
    }
    if rem == 2 {
        let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12);
        out.push((n >> 16) as u8);
    } else if rem == 3 {
        let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12) | ((vals[i + 2] as u32) << 6);
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
    }
    Some(out)
}

/// 去掉复制粘贴时常见的空白/换行/零宽字符。
fn strip_noise(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\t' | ' ' | '\u{200b}' | '\u{feff}'))
        .collect::<String>()
        .trim()
        .to_string()
}

// ---------------------------------------------------------------------------
// 2048 位大整数模幂（固定 64 个 u32 limb，小端序）
// ---------------------------------------------------------------------------
const LIMBS: usize = 64;
type Big = [u32; LIMBS];

fn big_from_be(bytes: &[u8]) -> Option<Big> {
    if bytes.len() > LIMBS * 4 {
        return None;
    }
    let mut out = [0u32; LIMBS];
    let mut idx = 0usize;
    let mut i = bytes.len();
    while i > 0 {
        let start = i.saturating_sub(4);
        let mut v = 0u32;
        for &b in &bytes[start..i] {
            v = (v << 8) | b as u32;
        }
        out[idx] = v;
        idx += 1;
        i = start;
    }
    Some(out)
}

fn big_to_be(v: &Big) -> [u8; 256] {
    let mut out = [0u8; 256];
    for i in 0..LIMBS {
        let b = v[LIMBS - 1 - i].to_be_bytes();
        out[4 * i..4 * i + 4].copy_from_slice(&b);
    }
    out
}

fn big_cmp(a: &Big, b: &Big) -> Ordering {
    for i in (0..LIMBS).rev() {
        match a[i].cmp(&b[i]) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

fn big_sub_assign(a: &mut Big, b: &Big) {
    let mut borrow: u64 = 0;
    for i in 0..LIMBS {
        let av = a[i] as u64;
        let bv = b[i] as u64 + borrow;
        if av >= bv {
            a[i] = (av - bv) as u32;
            borrow = 0;
        } else {
            a[i] = (av + (1u64 << 32) - bv) as u32;
            borrow = 1;
        }
    }
}

fn big_mul(a: &Big, b: &Big) -> [u32; LIMBS * 2] {
    let mut out = [0u32; LIMBS * 2];
    for i in 0..LIMBS {
        let ai = a[i] as u64;
        if ai == 0 {
            continue;
        }
        let mut carry: u64 = 0;
        for j in 0..LIMBS {
            let cur = out[i + j] as u64 + ai * (b[j] as u64) + carry;
            out[i + j] = cur as u32;
            carry = cur >> 32;
        }
        out[i + LIMBS] = carry as u32;
    }
    out
}

fn big_mod_product(x: &[u32; LIMBS * 2], n: &Big) -> Big {
    // 逐位长除法：rem = (rem << 1) | bit，若 rem >= n 则减 n。
    let mut rem = [0u32; LIMBS + 1];
    for bit_idx in (0..LIMBS * 2 * 32).rev() {
        let bit = (x[bit_idx / 32] >> (bit_idx % 32)) & 1;
        let mut carry = bit as u64;
        for l in 0..=LIMBS {
            let v = ((rem[l] as u64) << 1) | carry;
            rem[l] = v as u32;
            carry = v >> 32;
        }
        let ge = if rem[LIMBS] != 0 {
            true
        } else {
            let mut cmp = Ordering::Equal;
            for i in (0..LIMBS).rev() {
                match rem[i].cmp(&n[i]) {
                    Ordering::Equal => continue,
                    other => {
                        cmp = other;
                        break;
                    }
                }
            }
            cmp != Ordering::Less
        };
        if ge {
            let mut borrow: u64 = 0;
            for i in 0..LIMBS {
                let rv = rem[i] as u64;
                let nv = n[i] as u64 + borrow;
                if rv >= nv {
                    rem[i] = (rv - nv) as u32;
                    borrow = 0;
                } else {
                    rem[i] = (rv + (1u64 << 32) - nv) as u32;
                    borrow = 1;
                }
            }
            // rem[LIMBS] - borrow：由于 rem >= n 且 rem < 2^2048 + n，结果 < 2^2048，最高 limb 必归零。
            rem[LIMBS] = rem[LIMBS].wrapping_sub(borrow as u32);
        }
    }
    let mut out = [0u32; LIMBS];
    out.copy_from_slice(&rem[..LIMBS]);
    out
}

fn big_mul_mod(a: &Big, b: &Big, n: &Big) -> Big {
    big_mod_product(&big_mul(a, b), n)
}

fn big_modpow(base: &Big, exp: u32, n: &Big) -> Big {
    let mut result = [0u32; LIMBS];
    result[0] = 1;
    let mut base_reduced = *base;
    // 若 base >= n，先做一次取模（签名的模幂输入要求 base < n，由调用方校验；这里稳妥起见循环减）。
    while big_cmp(&base_reduced, n) != Ordering::Less {
        big_sub_assign(&mut base_reduced, n);
    }
    let mut b = base_reduced;
    let mut e = exp;
    while e > 0 {
        if e & 1 == 1 {
            result = big_mul_mod(&result, &b, n);
        }
        e >>= 1;
        if e > 0 {
            b = big_mul_mod(&b, &b, n);
        }
    }
    result
}

fn pub_n() -> Big {
    let bytes = hex_decode(PUB_N_HEX).expect("内置公钥模数必须合法");
    big_from_be(&bytes).expect("公钥模数长度必须为 256 字节")
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    let h = hex.trim();
    if h.len() % 2 != 0 {
        return None;
    }
    let b = h.as_bytes();
    let mut out = Vec::with_capacity(h.len() / 2);
    for i in (0..b.len()).step_by(2) {
        let hi = (b[i] as char).to_digit(16)?;
        let lo = (b[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

/// EMSA-PKCS1-v1_5（SHA-256）编码，模长 k = 256 字节。
fn pkcs1_v15_sha256(msg: &[u8]) -> [u8; 256] {
    const DER_PREFIX: [u8; 19] = [
        0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00,
        0x04, 0x20,
    ];
    let digest = sha256(msg);
    let mut em = [0u8; 256];
    em[0] = 0x00;
    em[1] = 0x01;
    let t_len = DER_PREFIX.len() + digest.len();
    let ps_len = 256 - 3 - t_len;
    for b in &mut em[2..2 + ps_len] {
        *b = 0xff;
    }
    let sep = 2 + ps_len;
    em[sep] = 0x00;
    em[sep + 1..sep + 1 + DER_PREFIX.len()].copy_from_slice(&DER_PREFIX);
    em[sep + 1 + DER_PREFIX.len()..].copy_from_slice(&digest);
    em
}

/// 用内置公钥校验 payload 的 RSA-2048 签名。
pub fn verify_payload(payload: &str, sig_b64: &str) -> bool {
    let Some(sig_bytes) = b64url_decode(sig_b64) else {
        return false;
    };
    if sig_bytes.len() != 256 {
        return false;
    }
    let Some(sig) = big_from_be(&sig_bytes) else {
        return false;
    };
    let n = pub_n();
    if big_cmp(&sig, &n) != Ordering::Less {
        return false;
    }
    let recovered = big_modpow(&sig, PUB_E, &n);
    let recovered_bytes = big_to_be(&recovered);
    recovered_bytes[..] == pkcs1_v15_sha256(payload.as_bytes())[..]
}

// ---------------------------------------------------------------------------
// 机器码（与《自动化充值软件》/ 登录加密 licensing.py 逐字节一致）
// ---------------------------------------------------------------------------
pub fn normalize_machine_code(mc: &str) -> String {
    mc.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

pub fn format_machine_code(code: &str) -> String {
    let norm = normalize_machine_code(code);
    let chunks: Vec<String> = norm.as_bytes().chunks(5).map(|c| String::from_utf8_lossy(c).to_string()).collect();
    chunks.join("-")
}

fn machine_guid() -> String {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};
    use winreg::RegKey;
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
            "SOFTWARE\\Microsoft\\Cryptography",
            KEY_READ | view,
        ) {
            if let Ok(val) = key.get_value::<String, _>("MachineGuid") {
                return val.trim().to_string();
            }
        }
    }
    String::new()
}

fn volume_serial(drive: &str) -> String {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    let root: Vec<u16> = drive.encode_utf16().chain(std::iter::once(0)).collect();
    let mut serial: u32 = 0;
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    if ok != 0 {
        format!("{:08X}", serial)
    } else {
        String::new()
    }
}

/// 本机机器码（显示形式，5 位一组带连字符，如 `B3DFC-B9A0C-B628E-8C772`）。
pub fn machine_code() -> String {
    let guid = machine_guid();
    let vol = volume_serial("C:\\");
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default()
        .trim()
        .to_string();
    let cpu = std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default().trim().to_string();
    let raw = format!("{}|{}|{}|{}", guid, vol, host, cpu);
    if raw.chars().all(|c| c == '|') {
        let user = std::env::var("USERNAME").unwrap_or_default();
        let digest = sha256(format!("FALLBACK|{}", user).as_bytes());
        return format_machine_code(&hex_lower(&digest)[..20].to_ascii_uppercase());
    }
    let digest = sha256(raw.as_bytes());
    let hex = hex_lower(&digest).to_ascii_uppercase();
    format_machine_code(&format!("{}-{}", &hex[..10], &hex[10..20]))
}

// ---------------------------------------------------------------------------
// 日期工具
// ---------------------------------------------------------------------------
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((m as i64) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + (d as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 解析 `YYYYMMDD` 为自 1970-01-01 起的天数；非法日期返回 None。
pub fn parse_ymd_days(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: u32 = s[4..6].parse().ok()?;
    let d: u32 = s[6..8].parse().ok()?;
    if !(1..=12).contains(&m) || d == 0 || d > 31 {
        return None;
    }
    let days = days_from_civil(y, m, d);
    let (yy, mm, dd) = civil_from_days(days);
    if yy == y && mm == m && dd == d {
        Some(days)
    } else {
        None
    }
}

pub fn ymd_to_dashed(ymd: &str) -> String {
    let s = ymd.trim();
    if s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &s[0..4], &s[4..6], &s[6..8])
    } else {
        s.to_string()
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn local_offset_secs() -> i64 {
    time::UtcOffset::current_local_offset().map(|o| o.whole_seconds() as i64).unwrap_or(0)
}

/// 指定 unix 时间戳（按本机时区）对应的自 1970-01-01 起的天数。
fn local_days_at(ts: u64) -> i64 {
    ((ts as i64) + local_offset_secs()).div_euclid(86400)
}

fn ymd_from_ts(ts: u64) -> String {
    let (y, m, d) = civil_from_days(local_days_at(ts));
    format!("{:04}{:02}{:02}", y, m, d)
}

// ---------------------------------------------------------------------------
// 授权码解析与校验
// ---------------------------------------------------------------------------
#[derive(Clone, Debug, Default)]
pub struct CheckOutcome {
    pub ok: bool,
    pub expired: bool,
    pub reason: String,
    pub expire_ymd: String,
    pub days_left: i64,
}

pub fn normalize_license_input(code: &str) -> String {
    strip_noise(code)
}

/// 校验授权码（结构 → 公钥验签 → 机器码绑定 → 到期日）。永不 panic。
pub fn check_license_code(code: &str, machine: &str, today_days: i64) -> CheckOutcome {
    let mut out = CheckOutcome::default();
    let local_mc = normalize_machine_code(machine);
    let s = normalize_license_input(code);
    if s.is_empty() {
        out.reason = "尚未填写授权码".into();
        return out;
    }
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 3 || parts[0] != LICENSE_PREFIX || parts[1].is_empty() || parts[2].is_empty() {
        out.reason = "授权码格式不正确（应为 ACPAY1.xxx.yyy 三段）".into();
        return out;
    }
    let Some(payload_bytes) = b64url_decode(parts[1]) else {
        out.reason = "授权码格式不正确（payload 无法解码）".into();
        return out;
    };
    let Ok(payload) = String::from_utf8(payload_bytes) else {
        out.reason = "授权码格式不正确（payload 不是合法文本）".into();
        return out;
    };
    let Some((mc_raw, exp_raw)) = payload.split_once('|') else {
        out.reason = "授权码格式不正确（payload 缺少分隔符）".into();
        return out;
    };
    if mc_raw.is_empty() || exp_raw.is_empty() {
        out.reason = "授权码格式不正确（payload 内容不完整）".into();
        return out;
    }
    out.expire_ymd = exp_raw.trim().to_string();
    if !verify_payload(&payload, parts[2]) {
        out.reason = "授权码签名校验失败：可能被篡改，或不是由配套计算器签发".into();
        return out;
    }
    if normalize_machine_code(mc_raw) != local_mc {
        out.reason = format!("授权码与本机不匹配：该码是给 {} 签发的", format_machine_code(mc_raw));
        return out;
    }
    let Some(exp_days) = parse_ymd_days(exp_raw) else {
        out.reason = format!("授权码有效期无法解析：{}", exp_raw);
        return out;
    };
    let days = exp_days - today_days;
    out.days_left = days;
    if days < 0 {
        out.expired = true;
        out.reason = format!("授权已过期：到期日 {}（已超期 {} 天）", ymd_to_dashed(exp_raw), -days);
        return out;
    }
    out.ok = true;
    out.reason = format!("授权有效：到期日 {}（剩余 {} 天）", ymd_to_dashed(exp_raw), days);
    out
}

// ---------------------------------------------------------------------------
// 授权状态视图
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LicenseState {
    Trial,
    Licensed,
    ExpiredTrial,
    ExpiredLicense,
    InvalidLicense,
}

impl LicenseState {
    pub fn as_str(self) -> &'static str {
        match self {
            LicenseState::Trial => "trial",
            LicenseState::Licensed => "licensed",
            LicenseState::ExpiredTrial => "expired_trial",
            LicenseState::ExpiredLicense => "expired_license",
            LicenseState::InvalidLicense => "invalid_license",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            LicenseState::Trial => "免费试用中",
            LicenseState::Licensed => "已授权",
            LicenseState::ExpiredTrial => "免费试用已结束",
            LicenseState::ExpiredLicense => "授权已到期",
            LicenseState::InvalidLicense => "授权已失效",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LicenseView {
    pub state: LicenseState,
    /// 是否允许使用投屏功能（试用中或已授权且未到期）。
    pub active: bool,
    pub machine_code: String,
    /// 状态说明（失效/过期原因，或授权有效期说明）。
    pub reason: String,
    /// 当前有效凭证的到期日（YYYYMMDD）：试用中为试用截止日，已授权为授权到期日。
    pub expire_ymd: String,
    /// 试用截止日（YYYYMMDD），始终存在。
    pub trial_end_ymd: String,
    /// 已授权时的授权到期日（YYYYMMDD）。
    pub licensed_expire_ymd: String,
    /// 距离当前阶段到期还剩多少天（向上取整，最小 0）。
    pub days_left: i64,
    pub trial_days: i64,
    /// 存储中是否存在授权码（用于区分“未激活”与“授权失效”）。
    pub has_license_code: bool,
}

impl LicenseView {
    pub fn expire_date(&self) -> String {
        ymd_to_dashed(&self.expire_ymd)
    }

    pub fn trial_end_date(&self) -> String {
        ymd_to_dashed(&self.trial_end_ymd)
    }

    pub fn licensed_expire_date(&self) -> String {
        ymd_to_dashed(&self.licensed_expire_ymd)
    }

    /// 一行式状态（用于侧栏/顶栏/托盘/复制文本）。
    pub fn short_status(&self) -> String {
        match self.state {
            LicenseState::Trial => format!("免费试用中 · 剩余 {} 天（至 {}）", self.days_left.max(0), self.trial_end_date()),
            LicenseState::Licensed => format!("已授权 · 有效期至 {}", self.licensed_expire_date()),
            LicenseState::ExpiredTrial => format!("免费试用已到期（到期日 {}）", self.trial_end_date()),
            LicenseState::ExpiredLicense => format!("授权已到期（到期日 {}）", self.licensed_expire_date()),
            LicenseState::InvalidLicense => format!("授权已失效：{}", self.reason),
        }
    }

    /// 授权页信息栏「当前状态」短文案。
    pub fn lock_status_brief(&self) -> String {
        match self.state {
            LicenseState::Trial => format!("试用中 · 剩余 {} 天", self.days_left.max(0)),
            LicenseState::Licensed => format!("已授权 · 至 {}", self.licensed_expire_date()),
            LicenseState::ExpiredTrial => format!("试用到期 · {}", self.trial_end_date()),
            LicenseState::ExpiredLicense => format!("授权到期 · {}", self.licensed_expire_date()),
            LicenseState::InvalidLicense => "授权失效 · 需重新授权".into(),
        }
    }

    /// 顶栏授权徽标短文案。
    pub fn badge_text(&self) -> String {
        match self.state {
            LicenseState::Trial => format!("试用剩余 {} 天", self.days_left.max(0)),
            LicenseState::Licensed => format!("已授权 · 至 {}", self.licensed_expire_date()),
            LicenseState::ExpiredTrial => "试用已到期".into(),
            LicenseState::ExpiredLicense => "授权已到期".into(),
            LicenseState::InvalidLicense => "授权已失效".into(),
        }
    }

    pub fn lock_subtitle(&self) -> String {
        match self.state {
            LicenseState::ExpiredTrial => format!(
                "本机 {} 天免费试用已到期，需要重新授权后才能继续使用投屏功能。",
                self.trial_days
            ),
            LicenseState::ExpiredLicense => format!(
                "本机授权已于 {} 到期，需要重新授权后才能继续使用投屏功能。",
                self.licensed_expire_date()
            ),
            LicenseState::InvalidLicense => format!(
                "{}。请重新授权后继续使用投屏功能。",
                self.reason.trim_end_matches('。')
            ),
            _ => String::new(),
        }
    }

    /// 一键复制的授权申请信息：包含机器码、版本、设备名、当前状态与联系方式。
    pub fn request_text(&self, device_name: &str) -> String {
        let mut s = String::new();
        s.push_str("【投屏软件授权申请】\n");
        s.push_str(&format!("机器码：{}\n", self.machine_code));
        s.push_str(&format!("软件版本：v{}\n", APP_VERSION));
        s.push_str(&format!("设备名称：{}\n", device_name));
        s.push_str(&format!("授权状态：{}\n", self.short_status()));
        s.push_str(&format!("软件名称：{}\n", APP_NAME));
        s.push_str(&format!("收件邮箱：{}\n", SUPPORT_EMAIL));
        s.push_str("请根据以上机器码为我生成授权码并回复，谢谢！\n");
        s
    }
}

// ---------------------------------------------------------------------------
// DPAPI 与记录存储
// ---------------------------------------------------------------------------
fn dpapi_protect(plain: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    use windows_sys::Win32::Foundation::LocalFree;
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: plain.len() as u32, pbData: plain.as_ptr() as *mut u8 };
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut output,
        );
        if ok == 0 || output.pbData.is_null() {
            return None;
        }
        let buf = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as _);
        Some(buf)
    }
}

fn dpapi_unprotect(blob: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    use windows_sys::Win32::Foundation::LocalFree;
    if blob.is_empty() {
        return None;
    }
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: blob.len() as u32, pbData: blob.as_ptr() as *mut u8 };
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut output,
        );
        if ok == 0 || output.pbData.is_null() {
            return None;
        }
        let buf = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as _);
        Some(buf)
    }
}

fn reg_read_first_run() -> Option<u64> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(REG_PATH).ok()?;
    key.get_value::<u32, _>(REG_VALUE).ok().map(|v| v as u64)
}

fn reg_write_first_run(v: u64) {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    if let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(REG_PATH) {
        let _ = key.set_value(REG_VALUE, &(v as u32));
    }
}

#[derive(Clone, Debug)]
struct Record {
    first_run: u64,
    last_run: u64,
    license: String,
}

fn load_record(data_dir: &Path) -> Option<Record> {
    let path = data_dir.join(LICENSE_FILE_NAME);
    let blob = fs::read(&path).ok()?;
    let plain = dpapi_unprotect(&blob)?;
    let v: Value = serde_json::from_slice(&plain).ok()?;
    let first_run = v.get("first_run").and_then(Value::as_u64)?;
    let last_run = v.get("last_run").and_then(Value::as_u64).unwrap_or(first_run);
    let license = v.get("license").and_then(Value::as_str).unwrap_or("").to_string();
    Some(Record { first_run, last_run, license })
}

fn save_record(data_dir: &Path, rec: &Record, use_registry: bool) {
    let _ = fs::create_dir_all(data_dir);
    let v = json!({
        "first_run": rec.first_run,
        "last_run": rec.last_run,
        "license": rec.license,
    });
    let text = serde_json::to_vec(&v).unwrap_or_default();
    if let Some(blob) = dpapi_protect(&text) {
        let path = data_dir.join(LICENSE_FILE_NAME);
        let tmp = data_dir.join(format!("{}.tmp", LICENSE_FILE_NAME));
        if fs::write(&tmp, &blob).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
    if use_registry {
        reg_write_first_run(rec.first_run);
    }
}

// ---------------------------------------------------------------------------
// 授权管理器
// ---------------------------------------------------------------------------
pub struct LicenseManager {
    data_dir: PathBuf,
    machine: String,
    use_registry: bool,
    rec: Mutex<Record>,
    view: RwLock<LicenseView>,
    active: AtomicBool,
    last_persist: Mutex<(u64, Instant)>,
    /// 最近一次完整评估（含 RSA 验签）时所在的本机日期（自 1970-01-01 起的天数）。
    last_eval_day: Mutex<i64>,
}

impl LicenseManager {
    /// 初始化：读取（或创建）试用/授权记录，计算当前授权状态。
    pub fn init(data_dir: &Path, use_registry: bool) -> Arc<Self> {
        let machine = machine_code();
        let now = unix_now();
        let file_rec = load_record(data_dir);
        if file_rec.is_none() && data_dir.join(LICENSE_FILE_NAME).exists() {
            crate::log_warn!("license.dat 无法解密或已损坏，按首次运行重新计算试用期");
        }
        let reg_first = if use_registry { reg_read_first_run() } else { None };
        let file_first = file_rec.as_ref().map(|r| r.first_run);
        let mut first_run = match (file_first, reg_first) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => now,
        };
        if first_run > now + 300 {
            // 系统时间明显异常（早于安装时间）：以当前时间为准。
            first_run = now;
        }
        let mut last_run = file_rec.as_ref().map(|r| r.last_run).unwrap_or(now);
        if last_run > now + 366 * 86400 {
            last_run = now;
        }
        last_run = last_run.max(now);
        let license = file_rec.as_ref().map(|r| r.license.clone()).unwrap_or_default();
        let rec = Record { first_run, last_run, license };
        save_record(data_dir, &rec, use_registry);
        let view = evaluate(&rec, now, &machine);
        let active = view.active;
        let mgr = Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            machine,
            use_registry,
            rec: Mutex::new(rec.clone()),
            view: RwLock::new(view),
            active: AtomicBool::new(active),
            last_persist: Mutex::new((now, Instant::now())),
            last_eval_day: Mutex::new(local_days_at(now.max(rec.last_run))),
        });
        crate::log_info!(
            "授权状态：{}；机器码={}；试用截止={}",
            mgr.view().short_status(),
            mgr.machine,
            mgr.view().trial_end_date()
        );
        mgr
    }

    pub fn machine_code(&self) -> &str {
        &self.machine
    }

    pub fn view(&self) -> LicenseView {
        self.view.read().unwrap().clone()
    }

    pub fn is_active(&self) -> bool {
        self.active.load(AOrd::SeqCst)
    }

    /// 重新按当前时间评估状态（由看门狗周期性调用）。
    /// 返回 true 表示 active（是否可用）发生了变化，调用方应通知界面刷新。
    pub fn refresh(&self) -> bool {
        let now = unix_now();
        let mut rec = self.rec.lock().unwrap();
        let mut advanced = false;
        if now > rec.last_run {
            rec.last_run = now;
            advanced = true;
        }
        let eff_now = rec.last_run.max(now);
        let today_days = local_days_at(eff_now);
        // 是否必须重新做完整评估（含 RSA 验签）：
        //   · 跨天（剩余天数会变）；
        //   · 无授权码的试用状态跨过试用截止时刻（精确到秒生效）；
        //   · 已存授权码但上次评估不在今天（到期日按天变化）。
        // 其它情况只推进 last_run，不重复做 RSA 验签，避免常驻占用 CPU。
        let need_eval = {
            let last_day = *self.last_eval_day.lock().unwrap();
            if last_day != today_days {
                true
            } else {
                let cur = self.view.read().unwrap();
                let trial_end = rec.first_run.saturating_add((TRIAL_DAYS as u64) * 86400);
                cur.state == LicenseState::Trial && eff_now >= trial_end
            }
        };
        if !need_eval {
            if advanced {
                let mut lp = self.last_persist.lock().unwrap();
                if lp.1.elapsed().as_secs() >= 30 {
                    save_record(&self.data_dir, &rec, self.use_registry);
                    *lp = (now, Instant::now());
                }
            }
            return false;
        }
        let new_view = evaluate(&rec, now, &self.machine);
        *self.last_eval_day.lock().unwrap() = today_days;
        let old_active = self.active.load(AOrd::SeqCst);
        let changed_view = {
            let cur = self.view.read().unwrap();
            *cur != new_view
        };
        if changed_view {
            *self.view.write().unwrap() = new_view.clone();
        }
        let active_changed = old_active != new_view.active;
        if active_changed {
            self.active.store(new_view.active, AOrd::SeqCst);
            crate::log_info!("授权可用状态变更：{}（{}）", new_view.active, new_view.short_status());
        }
        if advanced || active_changed || changed_view {
            let mut lp = self.last_persist.lock().unwrap();
            if active_changed || changed_view || lp.1.elapsed().as_secs() >= 30 {
                save_record(&self.data_dir, &rec, self.use_registry);
                *lp = (now, Instant::now());
            }
        }
        active_changed
    }

    /// 激活授权码：验签 → 绑定机器码 → 到期日校验 → 持久化。失败时保留原有状态并返回中文原因。
    pub fn activate(&self, raw_code: &str) -> Result<LicenseView, String> {
        let code = normalize_license_input(raw_code);
        if code.is_empty() {
            return Err("请粘贴授权码".into());
        }
        let now = unix_now();
        let mut rec = self.rec.lock().unwrap();
        let eff_now = rec.last_run.max(now);
        let today_days = local_days_at(eff_now);
        let outcome = check_license_code(&code, &self.machine, today_days);
        if !outcome.ok {
            return Err(outcome.reason);
        }
        rec.license = code;
        rec.last_run = eff_now;
        let view = evaluate(&rec, now, &self.machine);
        save_record(&self.data_dir, &rec, self.use_registry);
        *self.view.write().unwrap() = view.clone();
        self.active.store(view.active, AOrd::SeqCst);
        *self.last_eval_day.lock().unwrap() = local_days_at(rec.last_run.max(now));
        {
            let mut lp = self.last_persist.lock().unwrap();
            *lp = (now, Instant::now());
        }
        crate::log_info!("授权激活成功：{}", view.short_status());
        Ok(view)
    }
}

fn evaluate(rec: &Record, now: u64, machine: &str) -> LicenseView {
    // 防回拨：以“当前时间”和“历史最大运行时间”的较大者作为判定时间。
    let eff_now = rec.last_run.max(now);
    let today_days = local_days_at(eff_now);
    let trial_end_ts = rec.first_run.saturating_add((TRIAL_DAYS as u64) * 86400);
    let trial_end_ymd = ymd_from_ts(trial_end_ts);
    let trial_left_secs = trial_end_ts.saturating_sub(eff_now);
    let trial_days_left = ((trial_left_secs + 86399) / 86400) as i64;
    let trial_active = eff_now < trial_end_ts;

    let mut base = LicenseView {
        state: LicenseState::Trial,
        active: trial_active,
        machine_code: format_machine_code(machine),
        reason: String::new(),
        expire_ymd: trial_end_ymd.clone(),
        trial_end_ymd,
        licensed_expire_ymd: String::new(),
        days_left: trial_days_left.max(0),
        trial_days: TRIAL_DAYS,
        has_license_code: !rec.license.trim().is_empty(),
    };

    if rec.license.trim().is_empty() {
        if trial_active {
            base.state = LicenseState::Trial;
            base.reason = format!("免费试用中，剩余 {} 天", trial_days_left.max(0));
        } else {
            base.state = LicenseState::ExpiredTrial;
            base.active = false;
            base.days_left = 0;
            base.reason = format!("免费试用已于 {} 到期", ymd_to_dashed(&base.trial_end_ymd));
        }
        return base;
    }

    let outcome = check_license_code(&rec.license, machine, today_days);
    if outcome.ok {
        base.state = LicenseState::Licensed;
        base.active = true;
        base.expire_ymd = outcome.expire_ymd.clone();
        base.licensed_expire_ymd = outcome.expire_ymd.clone();
        base.days_left = outcome.days_left.max(0);
        base.reason = outcome.reason;
        return base;
    }
    if outcome.expired {
        base.state = LicenseState::ExpiredLicense;
        base.active = false;
        base.expire_ymd = outcome.expire_ymd.clone();
        base.licensed_expire_ymd = outcome.expire_ymd;
        base.days_left = 0;
        base.reason = outcome.reason;
        return base;
    }
    // 授权码无效（篡改/换机/格式错误）：试用期内仍可继续试用，试用到期后必须重新授权。
    if trial_active {
        base.state = LicenseState::Trial;
        base.active = true;
        base.reason = format!("免费试用中，剩余 {} 天（已存授权码无效：{}）", trial_days_left.max(0), outcome.reason);
        return base;
    }
    base.state = LicenseState::InvalidLicense;
    base.active = false;
    base.days_left = 0;
    base.reason = outcome.reason;
    base
}

// ---------------------------------------------------------------------------
// 剪贴板
// ---------------------------------------------------------------------------
/// 把文本写入系统剪贴板（CF_UNICODETEXT）。
pub fn set_clipboard_text(text: &str) -> bool {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * 2;
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let _ = GlobalUnlock(hmem);
        let ok = SetClipboardData(CF_UNICODETEXT as u32, hmem as _);
        if ok.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        let _ = CloseClipboard();
        true
    }
}

// ---------------------------------------------------------------------------
// 单元测试
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    const TEST_LICENSE_FUTURE: &str = "ACPAY1.QUFBQUFCQkJCQkNDQ0NDRERERER8MjA5OTEyMzE.h5fEPdxuHN2GXT_Eimrwv5mAcPIDjM43x9dDigUMaMYRr15fdH6O8sjKXpo6X_gWPCvbVZzfJNLfRmCRkeunbGU-qo3n7fqwOQYFlWd18qLewvJJID_2FnBxs2trN3K5mF_vJdsmBwsu7MuvEWxuHWLVZW4uXo4Z-jFka_rgMSj-dpz7dHJsUezh9BPVkRkT2ciQbwVGq5U9Lhgq7xJL8zPS1zW0coKBpCDkFw1CuMGt9V3UV1vrgFHv0Cu8GRP7nmIJx9nosbzwNjcPgNknT6Xsh04c4KFaBuP2k5IY0hzqnjW9CMo_leTjFs6qP2nz4Q1ZfQkLazdjUfnGFTX0Rg";
    const TEST_LICENSE_EXPIRED: &str = "ACPAY1.QUFBQUFCQkJCQkNDQ0NDRERERER8MjAyMDAxMDE.Uwighw9YbNyZpdiPf_x9fNLJOGdYpqSc3zQzeVeM4sp8EN3Gdx8uPXwTZ6DDv6UzAjcxbUvunJxCEJWyc6cKYc_MuVIz-t_1wza273UHE3EclXOXDZx-nW3q-6UeWIOWlak22fYOQJRU74bTEjlody0cehng27N0l08i439y8f2HiR7tNEas56cjG7ewWw2xDUnEm2Xvez_qQs9OyVfjgB9KwO726kOCgEFhm3l-fqnQBL41pyxoxKUOEx8-ea12sO2FiOvwxoi8SU-Xj-WaZ-7cKtwX2lfXxBdOGi-t1NgqOD1a8POE5seTT-r7J6BdGksNcMuZia84RVjr39f3Yw";
    const TEST_MC: &str = "AAAAA-BBBBB-CCCCC-DDDDD";

    #[test]
    fn sha256_matches_standard_vectors() {
        assert_eq!(
            hex_lower(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex_lower(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_lower(&sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn base64url_roundtrip() {
        for raw in [&b""[..], &b"a"[..], &b"ab"[..], &b"abc"[..], &b"hello world!"[..]] {
            let enc = b64url_encode(raw);
            assert!(!enc.contains('='));
            assert_eq!(b64url_decode(&enc).unwrap(), raw.to_vec());
        }
        assert!(b64url_decode("A").is_none());
    }

    #[test]
    fn valid_license_verifies_and_binds_machine() {
        let today = parse_ymd_days("20270101").unwrap();
        let r = check_license_code(TEST_LICENSE_FUTURE, TEST_MC, today);
        assert!(r.ok, "{}", r.reason);
        assert_eq!(r.expire_ymd, "20991231");
        assert!(r.days_left > 20000);
        // 去掉空格/换行/大小写分组不影响
        let noisy = format!(" {} \n", TEST_LICENSE_FUTURE);
        assert!(check_license_code(&noisy, "aaaaabbbbbcccccddddd", today).ok);
    }

    #[test]
    fn expired_license_is_reported_as_expired() {
        let today = parse_ymd_days("20270101").unwrap();
        let r = check_license_code(TEST_LICENSE_EXPIRED, TEST_MC, today);
        assert!(!r.ok);
        assert!(r.expired);
        assert!(r.reason.contains("已过期"), "{}", r.reason);
        // 到期日当天仍有效
        let on_day = parse_ymd_days("20200101").unwrap();
        assert!(check_license_code(TEST_LICENSE_EXPIRED, TEST_MC, on_day).ok);
        let before = parse_ymd_days("20191231").unwrap();
        assert!(check_license_code(TEST_LICENSE_EXPIRED, TEST_MC, before).ok);
    }

    #[test]
    fn tampered_signature_and_wrong_machine_are_rejected() {
        let today = parse_ymd_days("20270101").unwrap();
        let mut tampered = TEST_LICENSE_FUTURE.to_string();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        let r = check_license_code(&tampered, TEST_MC, today);
        assert!(!r.ok && !r.expired && r.reason.contains("签名校验失败"), "{}", r.reason);

        let r2 = check_license_code(TEST_LICENSE_FUTURE, "ZZZZZ-ZZZZZ-ZZZZZ-ZZZZZ", today);
        assert!(!r2.ok && !r2.expired && r2.reason.contains("不匹配"), "{}", r2.reason);

        assert!(!check_license_code("", TEST_MC, today).ok);
        assert!(!check_license_code("ACPAY1.xxx", TEST_MC, today).ok);
        assert!(!check_license_code("XXX.abc.def", TEST_MC, today).ok);
    }

    #[test]
    fn date_helpers() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(parse_ymd_days("20270229"), None); // 非闰年
        assert_eq!(parse_ymd_days("20240229"), Some(days_from_civil(2024, 2, 29)));
        assert_eq!(ymd_to_dashed("20271231"), "2027-12-31");
        let ts = 1798732800u64; // 2027-01-01 00:00 UTC 附近，仅校验可解析
        let ymd = ymd_from_ts(ts);
        assert_eq!(ymd.len(), 8);
    }

    #[test]
    fn trial_expires_after_seven_days_and_blocks_rollback() {
        let now = 1_800_000_000u64;
        let rec = Record { first_run: now, last_run: now, license: String::new() };
        let v = evaluate(&rec, now, TEST_MC);
        assert_eq!(v.state, LicenseState::Trial);
        assert!(v.active);
        assert_eq!(v.days_left, 7);
        let v2 = evaluate(&rec, now + 6 * 86400 + 10, TEST_MC);
        assert_eq!(v2.state, LicenseState::Trial);
        assert_eq!(v2.days_left, 1);
        let v3 = evaluate(&rec, now + 7 * 86400, TEST_MC);
        assert_eq!(v3.state, LicenseState::ExpiredTrial);
        assert!(!v3.active);
        // 回拨时间：last_run 更大时按 last_run 判定，仍为过期
        let rec_back = Record { first_run: now, last_run: now + 8 * 86400, license: String::new() };
        let v4 = evaluate(&rec_back, now + 86400, TEST_MC);
        assert_eq!(v4.state, LicenseState::ExpiredTrial);
        assert!(!v4.active);
    }

    #[test]
    fn license_overrides_trial_and_invalid_falls_back_to_trial() {
        let now = 1_800_000_000u64;
        let today = ymd_from_ts(now);
        let _ = today;
        let rec_valid = Record { first_run: now, last_run: now, license: TEST_LICENSE_FUTURE.into() };
        let v = evaluate(&rec_valid, now, TEST_MC);
        assert_eq!(v.state, LicenseState::Licensed);
        assert!(v.active);
        assert_eq!(v.licensed_expire_date(), "2099-12-31");

        let rec_expired = Record { first_run: now, last_run: now, license: TEST_LICENSE_EXPIRED.into() };
        let v2 = evaluate(&rec_expired, now, TEST_MC);
        // 授权到期优先于试用：到期即锁定，必须重新授权
        assert_eq!(v2.state, LicenseState::ExpiredLicense);
        assert!(!v2.active);
        assert_eq!(v2.licensed_expire_date(), "2020-01-01");
        // 已存授权码无效（篡改/错机）：试用期内仍可用，试用到期后锁定为“授权失效”
        let mut bad = TEST_LICENSE_FUTURE.to_string();
        bad.push('X');
        let rec_bad = Record { first_run: now, last_run: now, license: bad };
        assert_eq!(evaluate(&rec_bad, now, TEST_MC).state, LicenseState::Trial);
        let v3 = evaluate(&rec_bad, now + 8 * 86400, TEST_MC);
        assert_eq!(v3.state, LicenseState::InvalidLicense);
        assert!(!v3.active);
    }

    #[test]
    fn request_text_contains_machine_code_and_email() {
        let view = LicenseView {
            state: LicenseState::ExpiredTrial,
            active: false,
            machine_code: "B3DFC-B9A0C-B628E-8C772".into(),
            reason: String::new(),
            expire_ymd: "20270108".into(),
            trial_end_ymd: "20270108".into(),
            licensed_expire_ymd: String::new(),
            days_left: 0,
            trial_days: 7,
            has_license_code: false,
        };
        let text = view.request_text("PC投屏工具");
        assert!(text.contains("B3DFC-B9A0C-B628E-8C772"));
        assert!(text.contains(SUPPORT_EMAIL));
        assert!(text.contains("2027-01-08"));
        assert!(text.contains(APP_VERSION));
    }
}
