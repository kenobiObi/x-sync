//! JSON messages exchanged over the TLS WebSocket (one JSON object per text frame).

use serde::{Deserialize, Serialize};

/// Messages sent by the phone.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// First connection: pairing code displayed by `remotelink pair`.
    Pair {
        code: String,
        device_id: String,
        device_name: String,
    },
    /// Next connections: token received in `pair_ok`.
    Auth { device_id: String, token: String },
    Ping,
    /// Phone clipboard changed.
    ClipboardSet { text: String },
    /// Ask for the current computer clipboard.
    ClipboardGet,
    /// Relative pointer movement in pixels (fractions are accumulated).
    MouseMove { dx: f64, dy: f64 },
    MouseButton { button: MouseButton, action: ButtonAction },
    /// Scrolling in wheel notches; positive dy scrolls down, positive dx scrolls right.
    Scroll { dx: f64, dy: f64 },
    /// Special key with optional modifiers, e.g. {"key":"tab","modifiers":["alt"]}.
    Key {
        key: String,
        #[serde(default)]
        modifiers: Vec<String>,
    },
    /// Types text (through the clipboard + paste shortcut, works with every keyboard layout).
    Text {
        text: String,
        #[serde(default)]
        terminal: bool,
    },
    Power { action: PowerAction },
    SystemInfo,
    /// Removes this phone from the trusted devices.
    Unpair,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ButtonAction {
    Click,
    DoubleClick,
    Press,
    Release,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    Lock,
    Logout,
    Suspend,
    Hibernate,
    Reboot,
    Shutdown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Capabilities {
    pub clipboard: bool,
    pub input: bool,
    pub power: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SystemInfo {
    pub hostname: String,
    pub os: String,
    pub kernel: String,
    pub desktop: String,
    pub session_type: String,
    pub uptime_secs: u64,
    pub load_average: [f64; 3],
    pub memory_total_kb: u64,
    pub memory_available_kb: u64,
    pub battery_percent: Option<u8>,
    pub battery_status: Option<String>,
}

/// Messages sent by the computer.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Sent right after the TLS/WebSocket handshake.
    Hello {
        server_id: String,
        server_name: String,
        version: String,
        protocol: u32,
    },
    PairOk {
        token: String,
        server_id: String,
        server_name: String,
    },
    AuthOk {
        server_name: String,
        capabilities: Capabilities,
    },
    Pong,
    /// Computer clipboard changed (or answer to clipboard_get).
    Clipboard { text: String },
    SystemInfo { info: SystemInfo },
    PowerAck { action: PowerAction },
    Unpaired,
    Error { code: ErrorCode, message: String },
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    AuthRequired,
    AuthFailed,
    PairingNotActive,
    PairingWrongCode,
    Disabled,
    Unavailable,
    CommandFailed,
    TooLarge,
    Revoked,
}

impl ServerMessage {
    pub fn error(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code,
            message: message.into(),
        }
    }

    pub fn to_json(&self) -> String {
        // Serialization of these types cannot fail (no maps with non-string keys).
        serde_json::to_string(self).unwrap_or_else(|_| "{\"type\":\"error\"}".to_string())
    }
}
