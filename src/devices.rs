//! Trusted phones and pairing sessions.

use crate::config::{write_private, Paths};
use anyhow::{Context, Result};
use base64::Engine;
use rand::{Rng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

/// Validity of a pairing code.
pub const PAIRING_TTL_SECS: u64 = 300;
/// Wrong codes accepted before the pairing session is destroyed.
pub const PAIRING_MAX_ATTEMPTS: u32 = 5;

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

fn sha256_hex(data: &str) -> String {
    hex::encode(Sha256::digest(data.as_bytes()))
}

/// Constant-time comparison of two byte strings.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedDevice {
    pub id: String,
    pub name: String,
    /// SHA-256 of the access token (the token itself is never stored).
    pub token_hash: String,
    pub paired_at: u64,
    #[serde(default)]
    pub last_seen: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct DeviceStore {
    pub devices: Vec<TrustedDevice>,
}

impl DeviceStore {
    pub fn load(paths: &Paths) -> Result<Self> {
        let file = paths.devices_file();
        if !file.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(&file)?;
        serde_json::from_str(&text).with_context(|| format!("corrupted {}", file.display()))
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        write_private(&paths.devices_file(), serde_json::to_string_pretty(self)?.as_bytes())
    }

    /// Adds (or replaces) a device and returns its new plain-text access token.
    pub fn add(&mut self, id: &str, name: &str) -> String {
        let mut raw = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut raw);
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        self.devices.retain(|d| d.id != id);
        let now = now_secs();
        self.devices.push(TrustedDevice {
            id: id.to_string(),
            name: name.to_string(),
            token_hash: sha256_hex(&token),
            paired_at: now,
            last_seen: now,
        });
        token
    }

    /// Checks a device token in constant time.
    pub fn verify(&self, id: &str, token: &str) -> Option<&TrustedDevice> {
        let hash = sha256_hex(token);
        self.devices
            .iter()
            .find(|d| d.id == id && constant_time_eq(d.token_hash.as_bytes(), hash.as_bytes()))
    }

    pub fn contains(&self, id: &str) -> bool {
        self.devices.iter().any(|d| d.id == id)
    }

    pub fn touch(&mut self, id: &str) {
        if let Some(device) = self.devices.iter_mut().find(|d| d.id == id) {
            device.last_seen = now_secs();
        }
    }

    /// Removes devices whose id or name matches (case-insensitive for names). Returns how many.
    pub fn remove(&mut self, id_or_name: &str) -> usize {
        let before = self.devices.len();
        self.devices
            .retain(|d| d.id != id_or_name && !d.name.eq_ignore_ascii_case(id_or_name));
        before - self.devices.len()
    }
}

/// A pairing session created by `remotelink pair` and consumed by the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingSession {
    pub code: String,
    pub expires_at: u64,
    pub attempts: u32,
}

impl PairingSession {
    pub fn create(paths: &Paths) -> Result<Self> {
        let code = format!("{:06}", rand::thread_rng().gen_range(0..1_000_000u32));
        let session = Self {
            code,
            expires_at: now_secs() + PAIRING_TTL_SECS,
            attempts: 0,
        };
        session.save(paths)?;
        Ok(session)
    }

    pub fn load(paths: &Paths) -> Option<Self> {
        let text = fs::read_to_string(paths.pairing_file()).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        write_private(&paths.pairing_file(), serde_json::to_string(self)?.as_bytes())
    }

    pub fn clear(paths: &Paths) {
        let _ = fs::remove_file(paths.pairing_file());
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PairingResult {
    Accepted,
    WrongCode { attempts_left: u32 },
    NoSession,
}

/// Validates a pairing code against the active session (single use, rate limited).
pub fn check_pairing_code(paths: &Paths, code: &str) -> PairingResult {
    let Some(mut session) = PairingSession::load(paths) else {
        return PairingResult::NoSession;
    };
    if session.expires_at <= now_secs() || session.attempts >= PAIRING_MAX_ATTEMPTS {
        PairingSession::clear(paths);
        return PairingResult::NoSession;
    }
    if constant_time_eq(session.code.as_bytes(), code.trim().as_bytes()) {
        PairingSession::clear(paths);
        return PairingResult::Accepted;
    }
    session.attempts += 1;
    let attempts_left = PAIRING_MAX_ATTEMPTS.saturating_sub(session.attempts);
    if attempts_left == 0 {
        PairingSession::clear(paths);
    } else if session.save(paths).is_err() {
        PairingSession::clear(paths);
    }
    PairingResult::WrongCode { attempts_left }
}
