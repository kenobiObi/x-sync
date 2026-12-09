//! Graphical control panel (egui) using the RemoteLink palette.
//!
//! The GUI never talks to the daemon directly: it reads/writes the same files as the CLI
//! (config, trusted devices, pairing session) and drives the daemon through systemd.

use crate::config::{Config, Identity, Paths};
use crate::devices::{DeviceStore, PairingSession, TrustedDevice, now_secs, PAIRING_TTL_SECS};
use crate::ui::{pretty_fingerprint, BEIGE, GREEN, NIGHT, RED, TEAL, WHITE};
use anyhow::{anyhow, Result};
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Layout, RichText, Rounding, Sense, Stroke,
    Vec2,
};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

const SERVICE: &str = "remotelink.service";

fn col((r, g, b): (u8, u8, u8)) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Mixes the palette color `a` with `b` (t = 0 gives a, t = 1 gives b).
fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

fn card_fill() -> Color32 {
    mix(NIGHT, WHITE, 0.07)
}
fn card_hover() -> Color32 {
    mix(NIGHT, WHITE, 0.13)
}
fn card_stroke() -> Color32 {
    mix(NIGHT, WHITE, 0.16)
}
fn side_fill() -> Color32 {
    mix(NIGHT, (0, 0, 0), 0.30)
}

fn apply_theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = col(NIGHT);
    v.window_fill = col(NIGHT);
    v.extreme_bg_color = mix(NIGHT, (0, 0, 0), 0.35);
    v.faint_bg_color = card_fill();
    v.override_text_color = Some(col(WHITE));
    v.hyperlink_color = col(BEIGE);
    v.selection.bg_fill = col(TEAL);
    v.selection.stroke = Stroke::new(1.0_f32, col(WHITE));
    let round = Rounding::same(8.0);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.rounding = round;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, card_stroke());
    v.widgets.inactive.bg_fill = card_hover();
    v.widgets.inactive.weak_bg_fill = card_hover();
    v.widgets.hovered.bg_fill = mix(NIGHT, TEAL, 0.5);
    v.widgets.hovered.weak_bg_fill = mix(NIGHT, TEAL, 0.5);
    v.widgets.active.bg_fill = col(TEAL);
    v.widgets.active.weak_bg_fill = col(TEAL);
    ctx.set_visuals(v);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(14.0, 8.0);
    ctx.set_style(style);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Pair,
    Devices,
    Settings,
    Logs,
}

/// State refreshed every 1.5 s by a background thread.
#[derive(Default, Clone)]
struct Snapshot {
    running: bool,
    enabled: bool,
    service_installed: bool,
    uinput: bool,
    hosts: Vec<String>,
    devices: Vec<TrustedDevice>,
    pairing: Option<PairingSession>,
}

enum Msg {
    Snapshot(Snapshot),
    Toast { text: String, error: bool },
    Logs(String),
}

struct Toast {
    text: String,
    error: bool,
    until: Instant,
}

struct QrCache {
    json: String,
    size: usize,
    dark: Vec<bool>,
}

pub struct App {
    paths: Paths,
    identity: Identity,
    saved_config: Config,
    edit: Config,
    snapshot: Snapshot,
    tab: Tab,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    toast: Option<Toast>,
    logs: String,
    logs_loaded: bool,
    qr: Option<QrCache>,
    confirm_revoke: Option<String>,
    last_pairing_expiry: Option<u64>,
}

pub fn run(paths: Paths) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RemoteLink")
            .with_app_id("remotelink")
            .with_inner_size([980.0, 660.0])
            .with_min_inner_size([780.0, 540.0]),
        ..Default::default()
    };
    eframe::run_native(
        "RemoteLink",
        options,
        Box::new(move |cc| {
            apply_theme(&cc.egui_ctx);
            let app = App::new(paths, cc.egui_ctx.clone())?;
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow!("cannot start the GUI: {e}"))
}

fn systemctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("systemctl").arg("--user").args(args).output()
}

fn build_snapshot(paths: &Paths) -> Snapshot {
    let port = Config::load_or_create(paths)
        .map(|c| c.port)
        .unwrap_or(crate::config::DEFAULT_PORT);
    let enabled = systemctl(&["is-enabled", SERVICE])
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "enabled")
        .unwrap_or(false);
    let service_installed = systemctl(&["cat", SERVICE])
        .map(|o| o.status.success())
        .unwrap_or(false);
    Snapshot {
        running: crate::daemon_running(port),
        enabled,
        service_installed,
        uinput: std::fs::OpenOptions::new().write(true).open("/dev/uinput").is_ok(),
        hosts: crate::lan_addresses().iter().map(|ip| ip.to_string()).collect(),
        devices: DeviceStore::load(paths).map(|s| s.devices).unwrap_or_default(),
        pairing: PairingSession::load(paths).filter(|p| p.expires_at > now_secs()),
    }
}

impl App {
    fn new(paths: Paths, ctx: egui::Context) -> Result<Self> {
        let config = Config::load_or_create(&paths)?;
        let identity = Identity::load_or_create(&paths)?;
        let (tx, rx) = mpsc::channel();

        // Background refresh thread: ends when the window (and the receiver) is gone.
        {
            let (tx, paths, ctx) = (tx.clone(), paths.clone(), ctx);
            std::thread::spawn(move || loop {
                if tx.send(Msg::Snapshot(build_snapshot(&paths))).is_err() {
                    break;
                }
                ctx.request_repaint();
                std::thread::sleep(Duration::from_millis(1500));
            });
        }

        Ok(Self {
            paths,
            identity,
            edit: config.clone(),
            saved_config: config,
            snapshot: Snapshot::default(),
            tab: Tab::Dashboard,
            rx,
            tx,
            toast: None,
            logs: String::new(),
            logs_loaded: false,
            qr: None,
            confirm_revoke: None,
            last_pairing_expiry: None,
        })
    }

    fn show_toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            error,
            until: Instant::now() + Duration::from_secs(4),
        });
    }

    /// Runs `systemctl --user <args>` on a thread and reports the result as a toast.
    fn systemctl_async(&self, ctx: &egui::Context, args: Vec<&'static str>, ok_text: &'static str) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let msg = match systemctl(&args) {
                Ok(out) if out.status.success() => Msg::Toast { text: ok_text.into(), error: false },
                Ok(out) => {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let text = if err.is_empty() {
                        "Command failed. Is RemoteLink installed with install.sh?".to_string()
                    } else {
                        err
                    };
                    Msg::Toast { text, error: true }
                }
                Err(e) => Msg::Toast { text: format!("systemctl: {e}"), error: true },
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    fn load_logs_async(&self, ctx: &egui::Context) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let out = Command::new("journalctl")
                .args(["--user", "-u", SERVICE, "-n", "200", "--no-pager", "-o", "short-time"])
                .output();
            let text = match out {
                Ok(o) if o.status.success() && !o.stdout.is_empty() => {
                    String::from_utf8_lossy(&o.stdout).to_string()
                }
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr);
                    format!("No log available.\n{err}")
                }
                Err(e) => format!("journalctl: {e}"),
            };
            let _ = tx.send(Msg::Logs(text));
            ctx.request_repaint();
        });
    }

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Snapshot(snapshot) => {
                    // A pairing session that disappears before its expiry was consumed by a phone.
                    match (&snapshot.pairing, self.last_pairing_expiry) {
                        (None, Some(expiry)) if expiry > now_secs() => {
                            self.show_toast("Phone paired successfully", false);
                            self.last_pairing_expiry = None;
                        }
                        (Some(p), _) => self.last_pairing_expiry = Some(p.expires_at),
                        (None, _) => self.last_pairing_expiry = None,
                    }
                    self.snapshot = snapshot;
                }
                Msg::Toast { text, error } => self.show_toast(text, error),
                Msg::Logs(text) => {
                    self.logs = text;
                    self.logs_loaded = true;
                }
            }
        }
        if self.toast.as_ref().is_some_and(|t| t.until < Instant::now()) {
            self.toast = None;
        }
    }

    fn qr_for(&mut self, json: &str) -> Option<&QrCache> {
        if self.qr.as_ref().map(|q| q.json.as_str()) != Some(json) {
            use qrcode::{Color, EcLevel, QrCode};
            let code = QrCode::with_error_correction_level(json.as_bytes(), EcLevel::M).ok()?;
            self.qr = Some(QrCache {
                json: json.to_string(),
                size: code.width(),
                dark: code.to_colors().iter().map(|c| *c == Color::Dark).collect(),
            });
        }
        self.qr.as_ref()
    }
}

// ---------------------------------------------------------------- widgets

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let width = ui.available_width();
    egui::Frame::none()
        .fill(card_fill())
        .stroke(Stroke::new(1.0_f32, card_stroke()))
        .rounding(12.0)
        .inner_margin(16.0)
        .show(ui, |ui| {
            // Frame margin (16 x 2) + stroke (1 x 2) = 34 px: fix the inner width so text wraps.
            ui.set_min_width(width - 34.0);
            ui.set_max_width(width - 34.0);
            add(ui)
        })
        .inner
}

fn title(ui: &mut egui::Ui, text: &str, subtitle: &str) {
    ui.label(RichText::new(text).size(26.0).strong().color(col(WHITE)));
    ui.label(RichText::new(subtitle).size(14.0).color(col(BEIGE)));
    ui.add_space(6.0);
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(16.0).strong().color(col(WHITE)));
}

fn button(ui: &mut egui::Ui, text: &str, fill: Color32) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).strong().color(col(WHITE)))
            .fill(fill)
            .rounding(8.0)
            .min_size(Vec2::new(110.0, 34.0)),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
}

fn key_value(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.label(RichText::new(key).color(col(BEIGE)));
    ui.label(RichText::new(value).strong().color(col(WHITE)));
    ui.end_row();
}

fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 6.0, color);
}

fn chip(ui: &mut egui::Ui, label: &str, on: bool) {
    let (fill, text) = if on { (col(GREEN), "ON") } else { (mix(NIGHT, WHITE, 0.2), "OFF") };
    egui::Frame::none()
        .fill(card_hover())
        .rounding(20.0)
        .inner_margin(egui::Margin::symmetric(12.0, 6.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).color(col(WHITE)));
                egui::Frame::none()
                    .fill(fill)
                    .rounding(10.0)
                    .inner_margin(egui::Margin::symmetric(8.0, 2.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new(text).size(11.0).strong().color(col(WHITE)));
                    });
            });
        });
}

fn nav_item(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
    let fill = if selected {
        col(TEAL)
    } else if response.hovered() {
        mix(NIGHT, WHITE, 0.10)
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter().text(
        rect.left_center() + Vec2::new(16.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(15.0),
        col(WHITE),
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn paint_qr(ui: &mut egui::Ui, qr: &QrCache, target: f32) {
    const QUIET: usize = 3;
    let total = qr.size + QUIET * 2;
    let cell = (target / total as f32).floor().max(2.0);
    let side = cell * total as f32;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 10.0, col(WHITE));
    for y in 0..qr.size {
        for x in 0..qr.size {
            if qr.dark[y * qr.size + x] {
                let min = rect.min + Vec2::new((x + QUIET) as f32 * cell, (y + QUIET) as f32 * cell);
                painter.rect_filled(egui::Rect::from_min_size(min, Vec2::splat(cell)), 0.0, col(NIGHT));
            }
        }
    }
}

// ---------------------------------------------------------------- pages

impl App {
    fn page_dashboard(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        title(ui, "Dashboard", "State of the RemoteLink service on this computer");
        let snap = self.snapshot.clone();

        card(ui, |ui| {
            ui.horizontal(|ui| {
                dot(ui, if snap.running { col(GREEN) } else { col(RED) });
                ui.label(
                    RichText::new(if snap.running { "Service running" } else { "Service stopped" })
                        .size(20.0)
                        .strong(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if snap.running {
                        if button(ui, "Restart", col(TEAL)).clicked() {
                            self.systemctl_async(&ctx, vec!["restart", SERVICE], "Service restarted");
                        }
                        if button(ui, "Stop", col(RED)).clicked() {
                            self.systemctl_async(&ctx, vec!["stop", SERVICE], "Service stopped");
                        }
                    } else if button(ui, "Start", col(GREEN)).clicked() {
                        self.systemctl_async(&ctx, vec!["start", SERVICE], "Service started");
                    }
                });
            });
            if !snap.service_installed {
                ui.label(
                    RichText::new("The systemd user service is not installed: run ./install.sh (or install the .deb / .rpm package).")
                        .color(col(BEIGE)),
                );
            }
        });

        ui.columns(2, |cols| {
            card(&mut cols[0], |ui| {
                heading(ui, "Connection");
                egui::Grid::new("connection").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                    key_value(ui, "Computer", &self.saved_config.device_name);
                    key_value(
                        ui,
                        "Address",
                        &if snap.hosts.is_empty() { "no network".to_string() } else { snap.hosts.join(", ") },
                    );
                    key_value(ui, "Port", &self.saved_config.port.to_string());
                    key_value(ui, "Phones", &snap.devices.len().to_string());
                });
                ui.add_space(4.0);
                ui.label(RichText::new("Certificate fingerprint").color(col(BEIGE)));
                let fingerprint = pretty_fingerprint(&self.identity.fingerprint);
                ui.label(RichText::new(&fingerprint).monospace().size(11.0));
                if button(ui, "Copy fingerprint", mix(NIGHT, TEAL, 0.6)).clicked() {
                    ui.ctx().copy_text(fingerprint);
                    self.show_toast("Fingerprint copied", false);
                }
            });
            card(&mut cols[1], |ui| {
                heading(ui, "Features");
                // A grid (not horizontal_wrapped): framed chips would not wrap and widen the card.
                egui::Grid::new("feature_chips").num_columns(2).spacing([10.0, 10.0]).show(ui, |ui| {
                    chip(ui, "Clipboard", self.saved_config.clipboard_sync);
                    chip(ui, "Input", self.saved_config.input_control && snap.uinput);
                    ui.end_row();
                    chip(ui, "Power", self.saved_config.power_control);
                    chip(ui, "Discovery", self.saved_config.discovery);
                    ui.end_row();
                });
                if self.saved_config.input_control && !snap.uinput {
                    ui.label(
                        RichText::new("/dev/uinput is not accessible: log out and log in again after installing, or run 'sudo modprobe uinput'.")
                            .color(col(BEIGE)),
                    );
                }
                ui.add_space(6.0);
                heading(ui, "Start with my session");
                ui.horizontal(|ui| {
                    chip(ui, "Autostart", snap.enabled);
                    if snap.enabled {
                        if button(ui, "Disable", mix(NIGHT, WHITE, 0.25)).clicked() {
                            self.systemctl_async(&ctx, vec!["disable", SERVICE], "Autostart disabled");
                        }
                    } else if button(ui, "Enable", col(TEAL)).clicked() {
                        self.systemctl_async(&ctx, vec!["enable", SERVICE], "Autostart enabled");
                    }
                });
            });
        });
    }

    fn page_pair(&mut self, ui: &mut egui::Ui) {
        title(ui, "Pair a phone", "Scan the QR code with the RemoteLink Android app");

        let session = self.snapshot.pairing.clone();
        let json = session.as_ref().and_then(|s| {
            crate::pairing_json(&self.saved_config, &self.identity, self.snapshot.hosts.clone(), &s.code).ok()
        });

        card(ui, |ui| {
            ui.horizontal(|ui| {
                match (&session, &json) {
                    (Some(session), Some(json)) => {
                        let remaining = session.expires_at.saturating_sub(now_secs());
                        let json = json.clone();
                        if let Some(qr) = self.qr_for(&json) {
                            let qr = QrCache { json: String::new(), size: qr.size, dark: qr.dark.clone() };
                            paint_qr(ui, &qr, 300.0);
                        }
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Manual code").color(col(BEIGE)));
                            ui.label(RichText::new(&session.code).size(40.0).strong().monospace().color(col(WHITE)));
                            ui.label(
                                RichText::new(format!("Expires in {}:{:02}", remaining / 60, remaining % 60))
                                    .color(if remaining < 60 { col(RED) } else { col(BEIGE) }),
                            );
                            ui.add_space(8.0);
                            egui::Grid::new("pair_info").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                                key_value(ui, "Computer", &self.saved_config.device_name);
                                key_value(ui, "Address", &self.snapshot.hosts.join(", "));
                                key_value(ui, "Port", &self.saved_config.port.to_string());
                            });
                            ui.label(RichText::new("Fingerprint").color(col(BEIGE)));
                            ui.label(
                                RichText::new(pretty_fingerprint(&self.identity.fingerprint))
                                    .monospace()
                                    .size(10.0),
                            );
                        });
                    }
                    _ => {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("No active pairing code.").size(18.0).strong(),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "A code is valid {} minutes, works once, and is destroyed after 5 wrong attempts.",
                                    PAIRING_TTL_SECS / 60
                                ))
                                .color(col(BEIGE)),
                            );
                        });
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let label = if session.is_some() { "New code" } else { "Generate a code" };
                if button(ui, label, col(TEAL)).clicked() {
                    match PairingSession::create(&self.paths) {
                        Ok(created) => {
                            self.snapshot.pairing = Some(created.clone());
                            self.last_pairing_expiry = Some(created.expires_at);
                        }
                        Err(e) => self.show_toast(format!("{e:#}"), true),
                    }
                }
                if session.is_some() && button(ui, "Cancel", mix(NIGHT, WHITE, 0.25)).clicked() {
                    PairingSession::clear(&self.paths);
                    self.snapshot.pairing = None;
                    self.last_pairing_expiry = None;
                }
            });
            if !self.snapshot.running {
                ui.label(RichText::new("The service is stopped: start it from the Dashboard first.").color(col(BEIGE)));
            }
        });
    }

    fn page_devices(&mut self, ui: &mut egui::Ui) {
        title(ui, "Trusted phones", "Phones allowed to control this computer");
        let devices = self.snapshot.devices.clone();
        if devices.is_empty() {
            card(ui, |ui| {
                ui.label(RichText::new("No phone paired yet.").size(16.0));
                ui.label(RichText::new("Open the Pair tab to add one.").color(col(BEIGE)));
            });
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for device in devices {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&device.name).size(18.0).strong());
                            ui.label(
                                RichText::new(format!(
                                    "Paired {}  -  last seen {}",
                                    crate::format_time(device.paired_at),
                                    crate::format_time(device.last_seen)
                                ))
                                .color(col(BEIGE)),
                            );
                            ui.label(RichText::new(&device.id).monospace().size(10.0).color(col(BEIGE)));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.confirm_revoke.as_deref() == Some(device.id.as_str()) {
                                if button(ui, "Confirm", col(RED)).clicked() {
                                    let result = DeviceStore::load(&self.paths).and_then(|mut store| {
                                        store.remove(&device.id);
                                        store.save(&self.paths)
                                    });
                                    match result {
                                        Ok(()) => self.show_toast(format!("{} removed", device.name), false),
                                        Err(e) => self.show_toast(format!("{e:#}"), true),
                                    }
                                    self.confirm_revoke = None;
                                }
                                if button(ui, "Cancel", mix(NIGHT, WHITE, 0.25)).clicked() {
                                    self.confirm_revoke = None;
                                }
                            } else if button(ui, "Revoke", col(RED)).clicked() {
                                self.confirm_revoke = Some(device.id.clone());
                            }
                        });
                    });
                });
            }
        });
    }

    fn page_settings(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        title(ui, "Settings", "Stored in ~/.config/remotelink/config.toml");
        egui::ScrollArea::vertical().show(ui, |ui| {
            card(ui, |ui| {
                heading(ui, "Computer");
                egui::Grid::new("settings_general").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label(RichText::new("Name shown on the phone").color(col(BEIGE)));
                    ui.text_edit_singleline(&mut self.edit.device_name);
                    ui.end_row();
                    ui.label(RichText::new("Port").color(col(BEIGE)));
                    ui.add(egui::DragValue::new(&mut self.edit.port).range(1024..=65535));
                    ui.end_row();
                    ui.label(RichText::new("Clipboard check (ms)").color(col(BEIGE)));
                    ui.add(egui::Slider::new(&mut self.edit.clipboard_poll_ms, 100..=2000));
                    ui.end_row();
                });
            });
            card(ui, |ui| {
                heading(ui, "Features");
                ui.checkbox(&mut self.edit.clipboard_sync, "Real-time clipboard synchronization");
                ui.checkbox(&mut self.edit.input_control, "Cursor, keyboard and media control");
                ui.checkbox(&mut self.edit.power_control, "Power control (lock, suspend, reboot, shutdown...)");
                ui.checkbox(&mut self.edit.discovery, "Announce this computer on the local network");
                ui.checkbox(&mut self.edit.notifications, "Desktop notification when a phone connects");
            });
            let changed = serde_json::to_string(&self.edit).ok() != serde_json::to_string(&self.saved_config).ok();
            ui.horizontal(|ui| {
                if button(ui, "Save and restart", col(TEAL)).clicked() {
                    let mut config = self.edit.clone();
                    config.device_name = config.device_name.trim().to_string();
                    if config.device_name.is_empty() {
                        config.device_name = crate::config::hostname();
                    }
                    match config.save(&self.paths) {
                        Ok(()) => {
                            self.edit = config.clone();
                            self.saved_config = config;
                            self.systemctl_async(&ctx, vec!["restart", SERVICE], "Settings saved, service restarted");
                        }
                        Err(e) => self.show_toast(format!("{e:#}"), true),
                    }
                }
                if button(ui, "Reset changes", mix(NIGHT, WHITE, 0.25)).clicked() {
                    self.edit = self.saved_config.clone();
                }
                if changed {
                    ui.label(RichText::new("Unsaved changes").color(col(BEIGE)));
                }
            });
        });
    }

    fn page_logs(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        title(ui, "Logs", "Last 200 lines of the service journal");
        if !self.logs_loaded {
            self.logs_loaded = true;
            self.logs = "Loading...".into();
            self.load_logs_async(&ctx);
        }
        ui.horizontal(|ui| {
            if button(ui, "Refresh", col(TEAL)).clicked() {
                self.load_logs_async(&ctx);
            }
            if button(ui, "Copy", mix(NIGHT, WHITE, 0.25)).clicked() {
                ui.ctx().copy_text(self.logs.clone());
                self.show_toast("Logs copied", false);
            }
        });
        egui::Frame::none()
            .fill(mix(NIGHT, (0, 0, 0), 0.35))
            .rounding(10.0)
            .inner_margin(12.0)
            .show(ui, |ui| {
                egui::ScrollArea::both().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                    ui.label(RichText::new(&self.logs).monospace().size(12.0).color(col(WHITE)));
                });
            });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_messages();
        ctx.request_repaint_after(Duration::from_secs(1));

        egui::SidePanel::left("nav")
            .exact_width(210.0)
            .resizable(false)
            .frame(egui::Frame::none().fill(side_fill()).inner_margin(14.0))
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.label(RichText::new("RemoteLink").size(24.0).strong().color(col(WHITE)));
                ui.label(RichText::new("Linux <-> Android").size(12.0).color(col(BEIGE)));
                ui.add_space(16.0);
                for (tab, label) in [
                    (Tab::Dashboard, "Dashboard"),
                    (Tab::Pair, "Pair a phone"),
                    (Tab::Devices, "Phones"),
                    (Tab::Settings, "Settings"),
                    (Tab::Logs, "Logs"),
                ] {
                    if nav_item(ui, self.tab == tab, label).clicked() {
                        self.tab = tab;
                        if tab == Tab::Logs {
                            self.logs_loaded = false;
                        }
                    }
                }
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.horizontal(|ui| {
                        dot(ui, if self.snapshot.running { col(GREEN) } else { col(RED) });
                        ui.label(
                            RichText::new(if self.snapshot.running { "Running" } else { "Stopped" })
                                .color(col(BEIGE)),
                        );
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(col(NIGHT)).inner_margin(24.0))
            .show(ctx, |ui| match self.tab {
                Tab::Dashboard => self.page_dashboard(ui),
                Tab::Pair => self.page_pair(ui),
                Tab::Devices => self.page_devices(ui),
                Tab::Settings => self.page_settings(ui),
                Tab::Logs => self.page_logs(ui),
            });

        if let Some(toast) = &self.toast {
            egui::Area::new(egui::Id::new("toast"))
                .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-24.0, -24.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(if toast.error { col(RED) } else { col(TEAL) })
                        .rounding(10.0)
                        .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&toast.text).strong().color(col(WHITE)));
                        });
                });
        }
    }
}
