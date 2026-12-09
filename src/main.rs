//! RemoteLink - Linux side.
//!
//! `remotelink daemon` runs the server (started by the systemd user unit),
//! the other subcommands manage pairing and trusted phones.

mod clipboard;
mod config;
mod devices;
mod discovery;
#[cfg(feature = "gui")]
mod gui;
mod input;
mod power;
mod protocol;
mod server;
mod sysinfo;
mod ui;

use anyhow::Result;
use clap::{Parser, Subcommand};
use config::{Config, Identity, Paths, PROTOCOL_VERSION};
use devices::{DeviceStore, PairingSession, PAIRING_TTL_SECS};
use serde::Serialize;
use std::net::IpAddr;
use std::time::Duration;
use ui::{BEIGE, GREEN, NIGHT, RED, TEAL, WHITE};

#[derive(Parser)]
#[command(name = "remotelink", version, about = "Control this computer from your Android phone")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server (normally started by `systemctl --user start remotelink`)
    Daemon,
    /// Show a QR code and a 6-digit code to pair a new phone (valid 5 minutes)
    Pair,
    /// List trusted phones
    Devices,
    /// Remove a trusted phone (by id or name)
    Revoke { device: String },
    /// Show the server status, addresses and certificate fingerprint
    Status,
    /// List the key names accepted by the `key` command of the protocol
    Keys,
    /// Open the graphical control panel
    Gui,
}

/// Content of the pairing QR code (read by the Android app).
#[derive(Serialize)]
struct PairingPayload<'a> {
    app: &'static str,
    v: u32,
    name: &'a str,
    id: &'a str,
    hosts: Vec<String>,
    port: u16,
    fp: &'a str,
    code: &'a str,
}

/// JSON stored in the pairing QR code (read by the Android app).
pub(crate) fn pairing_json(
    config: &Config,
    identity: &Identity,
    hosts: Vec<String>,
    code: &str,
) -> Result<String> {
    let payload = PairingPayload {
        app: "remotelink",
        v: PROTOCOL_VERSION,
        name: &config.device_name,
        id: &identity.server_id,
        hosts,
        port: config.port,
        fp: &identity.fingerprint,
        code,
    };
    Ok(serde_json::to_string(&payload)?)
}

pub(crate) fn lan_addresses() -> Vec<IpAddr> {
    let mut list: Vec<IpAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .map(|i| i.ip())
        .filter(|ip| match ip {
            IpAddr::V4(v4) => !v4.is_link_local(),
            IpAddr::V6(_) => false, // keep the QR code small, IPv4 is enough on a LAN
        })
        .collect();
    list.sort();
    list.dedup();
    list
}

pub(crate) fn daemon_running(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(400),
    )
    .is_ok()
}

pub(crate) fn format_time(secs: u64) -> String {
    if secs == 0 {
        return "-".into();
    }
    let ago = devices::now_secs().saturating_sub(secs);
    match ago {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", ago / 60),
        3600..=86_399 => format!("{} h ago", ago / 3600),
        _ => format!("{} days ago", ago / 86_400),
    }
}

fn cmd_pair(paths: &Paths) -> Result<()> {
    let config = Config::load_or_create(paths)?;
    let identity = Identity::load_or_create(paths)?;
    let session = PairingSession::create(paths)?;
    let hosts: Vec<String> = lan_addresses().iter().map(|ip| ip.to_string()).collect();

    let json = pairing_json(&config, &identity, hosts.clone(), &session.code)?;

    ui::banner();
    if !daemon_running(config.port) {
        ui::warn("The daemon is not running: systemctl --user enable --now remotelink");
        println!();
    }
    println!("{}", ui::fg("Scan this QR code with the RemoteLink app:", WHITE));
    println!();
    print!("{}", ui::render_qr(&json)?);
    println!();
    println!(
        "{}  {}",
        ui::fg("Manual pairing code:", BEIGE),
        ui::badge(&session.code, NIGHT)
    );
    ui::kv("Computer", &config.device_name);
    ui::kv(
        "Address",
        &if hosts.is_empty() { "no network".to_string() } else { hosts.join(", ") },
    );
    ui::kv("Port", &config.port.to_string());
    ui::kv("Fingerprint", &ui::pretty_fingerprint(&identity.fingerprint));
    println!();
    println!(
        "{}",
        ui::fg(
            &format!("The code expires in {} minutes and works once.", PAIRING_TTL_SECS / 60),
            BEIGE
        )
    );
    Ok(())
}

fn cmd_devices(paths: &Paths) -> Result<()> {
    let store = DeviceStore::load(paths)?;
    ui::banner();
    if store.devices.is_empty() {
        println!("{}", ui::fg("No trusted phone. Run 'remotelink pair'.", BEIGE));
        return Ok(());
    }
    for device in &store.devices {
        println!("{}", ui::bold(&device.name, TEAL));
        ui::kv("id", &device.id);
        ui::kv("paired", &format_time(device.paired_at));
        ui::kv("last seen", &format_time(device.last_seen));
        println!();
    }
    Ok(())
}

fn cmd_revoke(paths: &Paths, device: &str) -> Result<()> {
    let mut store = DeviceStore::load(paths)?;
    let removed = store.remove(device);
    if removed == 0 {
        ui::warn(&format!("No trusted phone matches '{device}'"));
        std::process::exit(1);
    }
    store.save(paths)?;
    ui::ok(&format!("{removed} phone(s) removed; active connections are closed within 5 seconds"));
    Ok(())
}

fn cmd_status(paths: &Paths) -> Result<()> {
    let config = Config::load_or_create(paths)?;
    let identity = Identity::load_or_create(paths)?;
    let store = DeviceStore::load(paths)?;
    ui::banner();
    let running = daemon_running(config.port);
    println!(
        "  {:<14} {}",
        ui::fg("Daemon", BEIGE),
        if running { ui::badge("RUNNING", GREEN) } else { ui::badge("STOPPED", RED) }
    );
    ui::kv("Computer", &config.device_name);
    let hosts: Vec<String> = lan_addresses().iter().map(|ip| ip.to_string()).collect();
    ui::kv("Addresses", &if hosts.is_empty() { "-".into() } else { hosts.join(", ") });
    ui::kv("Port", &config.port.to_string());
    ui::kv("Fingerprint", &ui::pretty_fingerprint(&identity.fingerprint));
    ui::kv("Phones", &store.devices.len().to_string());
    let onoff = |b: bool| if b { "on" } else { "off" };
    ui::kv("Clipboard", onoff(config.clipboard_sync));
    ui::kv("Input", onoff(config.input_control));
    ui::kv("Power", onoff(config.power_control));
    ui::kv("Discovery", onoff(config.discovery));
    ui::kv("uinput", if std::fs::OpenOptions::new().write(true).open("/dev/uinput").is_ok() { "accessible" } else { "NOT accessible" });
    ui::kv("Config", &paths.config_file().display().to_string());
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = Paths::new()?;

    match cli.command {
        Command::Daemon => {
            tracing_subscriber::fmt()
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| "remotelink=info".into()),
                )
                .with_target(false)
                .init();
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            runtime.block_on(server::run_daemon(paths))
        }
        Command::Pair => cmd_pair(&paths),
        Command::Devices => cmd_devices(&paths),
        Command::Revoke { device } => cmd_revoke(&paths, &device),
        Command::Status => cmd_status(&paths),
        Command::Gui => {
            #[cfg(feature = "gui")]
            {
                gui::run(paths)
            }
            #[cfg(not(feature = "gui"))]
            {
                let _ = paths;
                anyhow::bail!("this build has no GUI: rebuild with `cargo build --release --features gui`")
            }
        }
        Command::Keys => {
            for name in input::key_names() {
                println!("{name}");
            }
            println!("{}", ui::fg("modifiers: ctrl shift alt altgr super", BEIGE));
            Ok(())
        }
    }
}
