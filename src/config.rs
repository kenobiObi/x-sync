//! Configuration, on-disk paths and the TLS identity of this computer.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const DEFAULT_PORT: u16 = 47800;
pub const PROTOCOL_VERSION: u32 = 1;
pub const MDNS_SERVICE_TYPE: &str = "_remotelink._tcp.local.";

/// All directories used by RemoteLink.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    pub fn new() -> Result<Self> {
        let dirs = directories::ProjectDirs::from("", "", "remotelink")
            .context("cannot determine the home directory")?;
        let paths = Self {
            config_dir: dirs.config_dir().to_path_buf(),
            data_dir: dirs.data_dir().to_path_buf(),
        };
        create_private_dir(&paths.config_dir)?;
        create_private_dir(&paths.data_dir)?;
        Ok(paths)
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    pub fn cert_file(&self) -> PathBuf {
        self.data_dir.join("cert.der")
    }
    pub fn key_file(&self) -> PathBuf {
        self.data_dir.join("key.der")
    }
    pub fn devices_file(&self) -> PathBuf {
        self.data_dir.join("devices.json")
    }
    pub fn pairing_file(&self) -> PathBuf {
        self.data_dir.join("pairing.json")
    }
    pub fn server_id_file(&self) -> PathBuf {
        self.data_dir.join("server_id")
    }
}

fn create_private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("cannot set permissions on {}", dir.display()))?;
    Ok(())
}

/// Writes a file atomically with mode 0600 (write to temp file, then rename).
pub fn write_private(path: &Path, contents: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("cannot write {}", tmp.display()))?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", path.display()))?;
    Ok(())
}

/// User configuration (~/.config/remotelink/config.toml).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// TCP port of the TLS WebSocket server.
    pub port: u16,
    /// Name shown on the phone.
    pub device_name: String,
    /// Real-time clipboard synchronization.
    pub clipboard_sync: bool,
    /// Mouse / keyboard / media keys through a virtual input device.
    pub input_control: bool,
    /// Lock, logout, suspend, hibernate, reboot, shutdown.
    pub power_control: bool,
    /// Announce the computer on the local network (mDNS / Zeroconf).
    pub discovery: bool,
    /// Show a desktop notification when a phone connects or pairs.
    pub notifications: bool,
    /// Clipboard polling interval in milliseconds.
    pub clipboard_poll_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            device_name: hostname(),
            clipboard_sync: true,
            input_control: true,
            power_control: true,
            discovery: true,
            notifications: true,
            clipboard_poll_ms: 400,
        }
    }
}

impl Config {
    /// Saves the configuration (used by the GUI settings page).
    pub fn save(&self, paths: &Paths) -> Result<()> {
        let text = toml::to_string_pretty(self)?;
        write_private(&paths.config_file(), text.as_bytes())
    }

    /// Loads the config, creating it with defaults when it does not exist.
    pub fn load_or_create(paths: &Paths) -> Result<Self> {
        let file = paths.config_file();
        if file.exists() {
            let text = fs::read_to_string(&file)
                .with_context(|| format!("cannot read {}", file.display()))?;
            let mut config: Config = toml::from_str(&text)
                .with_context(|| format!("invalid configuration in {}", file.display()))?;
            config.clipboard_poll_ms = config.clipboard_poll_ms.clamp(100, 5000);
            if config.device_name.trim().is_empty() {
                config.device_name = hostname();
            }
            Ok(config)
        } else {
            let config = Config::default();
            let text = toml::to_string_pretty(&config)?;
            write_private(&file, text.as_bytes())?;
            Ok(config)
        }
    }
}

pub fn hostname() -> String {
    gethostname::gethostname()
        .to_string_lossy()
        .trim()
        .to_string()
}

/// TLS identity: self-signed certificate whose SHA-256 fingerprint is pinned by the phone.
pub struct Identity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub fingerprint: String,
    pub server_id: String,
}

impl Identity {
    pub fn load_or_create(paths: &Paths) -> Result<Self> {
        let (cert_file, key_file) = (paths.cert_file(), paths.key_file());
        if !cert_file.exists() || !key_file.exists() {
            let certified = rcgen::generate_simple_self_signed(vec![
                "remotelink".to_string(),
                hostname(),
            ])
            .context("cannot generate the TLS certificate")?;
            write_private(&key_file, &certified.key_pair.serialize_der())?;
            write_private(&cert_file, certified.cert.der())?;
        }
        let cert_der = fs::read(&cert_file)?;
        let key_der = fs::read(&key_file)?;
        let fingerprint = hex::encode(Sha256::digest(&cert_der));

        let id_file = paths.server_id_file();
        let server_id = match fs::read_to_string(&id_file) {
            Ok(id) if !id.trim().is_empty() => id.trim().to_string(),
            _ => {
                let id = crate::devices::random_hex(16);
                write_private(&id_file, id.as_bytes())?;
                id
            }
        };

        Ok(Self {
            cert_der,
            key_der,
            fingerprint,
            server_id,
        })
    }
}
