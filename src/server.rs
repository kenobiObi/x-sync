//! TLS WebSocket server: authentication, pairing and command dispatch.

use crate::clipboard::{ClipboardHandle, MAX_CLIPBOARD_BYTES};
use crate::config::{Config, Identity, Paths, PROTOCOL_VERSION};
use crate::devices::{check_pairing_code, DeviceStore, PairingResult};
use crate::input::VirtualInput;
use crate::protocol::{
    Capabilities, ClientMessage, ErrorCode, PowerAction, ServerMessage,
};
use crate::{discovery, power, sysinfo};
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{interval, sleep, timeout, Instant, MissedTickBehavior};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use tracing::{debug, error, info, warn};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_TIMEOUT: Duration = Duration::from_secs(20);
/// The phone sends a ping every 15 s; a silent connection is closed after this delay.
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const REVOCATION_CHECK: Duration = Duration::from_secs(5);
const MAX_ID_LEN: usize = 128;

type Ws = WebSocketStream<tokio_rustls::server::TlsStream<TcpStream>>;

struct State {
    paths: Paths,
    config: Config,
    identity: Identity,
    clipboard: Option<ClipboardHandle>,
    input: Option<Arc<std::sync::Mutex<VirtualInput>>>,
    /// Serializes read-modify-write cycles on devices.json.
    devices_lock: tokio::sync::Mutex<()>,
}

impl State {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            clipboard: self.clipboard.is_some(),
            input: self.input.is_some(),
            power: self.config.power_control,
        }
    }

    fn notify(&self, title: &str, body: &str) {
        if !self.config.notifications {
            return;
        }
        let _ = std::process::Command::new("notify-send")
            .args(["--app-name=RemoteLink", "--icon=phone", title, body])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    /// Runs a (short, blocking) operation on the virtual input devices.
    fn with_input<R>(&self, f: impl FnOnce(&mut VirtualInput) -> Result<R>) -> Option<Result<R>> {
        let input = self.input.as_ref()?;
        Some(tokio::task::block_in_place(|| {
            let mut guard = input.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            f(&mut guard)
        }))
    }
}

fn tls_acceptor(identity: &Identity) -> Result<TlsAcceptor> {
    // ring keeps the build free of cmake/clang requirements (aws-lc-rs needs them).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(identity.cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der.clone())),
        )
        .context("invalid TLS certificate or key")?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

async fn bind(port: u16) -> Result<TcpListener> {
    // "[::]" accepts IPv4 and IPv6 on Linux (dual stack); fall back to IPv4 only.
    match TcpListener::bind(("::", port)).await {
        Ok(listener) => Ok(listener),
        Err(_) => TcpListener::bind(("0.0.0.0", port))
            .await
            .with_context(|| format!("cannot listen on port {port} (already in use?)")),
    }
}

pub async fn run_daemon(paths: Paths) -> Result<()> {
    let config = Config::load_or_create(&paths)?;
    let identity = Identity::load_or_create(&paths)?;
    let acceptor = tls_acceptor(&identity)?;

    let clipboard = config
        .clipboard_sync
        .then(|| ClipboardHandle::start(config.clipboard_poll_ms));

    let input = if config.input_control {
        match tokio::task::spawn_blocking(VirtualInput::new).await? {
            Ok(device) => {
                info!("virtual pointer and keyboard ready");
                Some(Arc::new(std::sync::Mutex::new(device)))
            }
            Err(err) => {
                error!("input control disabled: {err:#}");
                error!("run: sudo modprobe uinput && sudo udevadm trigger, then log out and in again");
                None
            }
        }
    } else {
        None
    };

    let listener = bind(config.port).await?;
    info!(
        "RemoteLink listening on port {} as '{}' (fingerprint {})",
        config.port, config.device_name, identity.fingerprint
    );

    let announcer = if config.discovery {
        match discovery::Announcer::start(
            &config.device_name,
            &identity.server_id,
            &identity.fingerprint,
            config.port,
        ) {
            Ok(a) => Some(a),
            Err(err) => {
                warn!("network discovery disabled: {err:#}");
                None
            }
        }
    } else {
        None
    };

    let state = Arc::new(State {
        paths,
        config,
        identity,
        clipboard,
        input,
        devices_lock: tokio::sync::Mutex::new(()),
    });

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, addr) = match accepted {
                    Ok(pair) => pair,
                    Err(err) => {
                        warn!("accept failed: {err}");
                        sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                let acceptor = acceptor.clone();
                let state = state.clone();
                tokio::spawn(async move {
                    if let Err(err) = handle_connection(stream, addr, acceptor, state).await {
                        debug!("{addr}: {err:#}");
                    }
                });
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = sigterm.recv() => break,
        }
    }

    info!("stopping");
    if let Some(a) = announcer {
        a.stop();
    }
    Ok(())
}

async fn send(ws: &mut Ws, message: ServerMessage) -> Result<()> {
    ws.send(Message::Text(message.to_json())).await?;
    Ok(())
}

/// Reads the next JSON message. Returns Ok(None) when the connection is closed.
fn parse(message: Message) -> Option<Result<ClientMessage, String>> {
    match message {
        Message::Text(text) => Some(serde_json::from_str(&text).map_err(|e| e.to_string())),
        Message::Binary(_) => Some(Err("binary frames are not supported".into())),
        _ => None, // ping / pong / close are handled by tungstenite
    }
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_ID_LEN && value.chars().all(|c| !c.is_control())
}

async fn handle_connection(
    stream: TcpStream,
    addr: SocketAddr,
    acceptor: TlsAcceptor,
    state: Arc<State>,
) -> Result<()> {
    let tls = timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream))
        .await
        .context("TLS handshake timeout")??;

    let mut ws_config = WebSocketConfig::default();
    ws_config.max_message_size = Some(MAX_CLIPBOARD_BYTES * 2 + 4096);
    ws_config.max_frame_size = Some(MAX_CLIPBOARD_BYTES * 2 + 4096);
    let mut ws = timeout(
        HANDSHAKE_TIMEOUT,
        tokio_tungstenite::accept_async_with_config(tls, Some(ws_config)),
    )
    .await
    .context("WebSocket handshake timeout")??;

    send(
        &mut ws,
        ServerMessage::Hello {
            server_id: state.identity.server_id.clone(),
            server_name: state.config.device_name.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol: PROTOCOL_VERSION,
        },
    )
    .await?;

    let Some((device_id, device_name)) = authenticate(&mut ws, addr, &state).await? else {
        let _ = ws.close(None).await;
        return Ok(());
    };

    info!("{addr}: '{device_name}' connected");
    state.notify("Phone connected", &device_name);
    let result = session(&mut ws, &state, &device_id).await;
    info!("{addr}: '{device_name}' disconnected");
    let _ = ws.close(None).await;
    result
}

/// Handles the first message (pair or auth). Returns the device id and name when accepted.
async fn authenticate(
    ws: &mut Ws,
    addr: SocketAddr,
    state: &State,
) -> Result<Option<(String, String)>> {
    let first = loop {
        let next = timeout(AUTH_TIMEOUT, ws.next())
            .await
            .context("authentication timeout")?;
        match next {
            None => return Ok(None),
            Some(message) => {
                if let Some(parsed) = parse(message?) {
                    break parsed;
                }
            }
        }
    };

    match first {
        Ok(ClientMessage::Pair {
            code,
            device_id,
            device_name,
        }) => {
            if !valid_id(&device_id) || !valid_id(&device_name) {
                send(ws, ServerMessage::error(ErrorCode::BadRequest, "invalid device id or name")).await?;
                return Ok(None);
            }
            match check_pairing_code(&state.paths, &code) {
                PairingResult::Accepted => {
                    let token = {
                        let _guard = state.devices_lock.lock().await;
                        let mut store = DeviceStore::load(&state.paths)?;
                        let token = store.add(&device_id, &device_name);
                        store.save(&state.paths)?;
                        token
                    };
                    info!("{addr}: paired with '{device_name}'");
                    state.notify("New phone paired", &device_name);
                    send(
                        ws,
                        ServerMessage::PairOk {
                            token,
                            server_id: state.identity.server_id.clone(),
                            server_name: state.config.device_name.clone(),
                        },
                    )
                    .await?;
                    send(ws, ServerMessage::AuthOk {
                        server_name: state.config.device_name.clone(),
                        capabilities: state.capabilities(),
                    })
                    .await?;
                    Ok(Some((device_id, device_name)))
                }
                PairingResult::WrongCode { attempts_left } => {
                    warn!("{addr}: wrong pairing code ({attempts_left} attempts left)");
                    send(
                        ws,
                        ServerMessage::error(
                            ErrorCode::PairingWrongCode,
                            format!("wrong code, {attempts_left} attempt(s) left"),
                        ),
                    )
                    .await?;
                    Ok(None)
                }
                PairingResult::NoSession => {
                    send(
                        ws,
                        ServerMessage::error(
                            ErrorCode::PairingNotActive,
                            "run 'remotelink pair' on the computer first",
                        ),
                    )
                    .await?;
                    Ok(None)
                }
            }
        }
        Ok(ClientMessage::Auth { device_id, token }) => {
            let accepted = {
                let _guard = state.devices_lock.lock().await;
                let mut store = DeviceStore::load(&state.paths)?;
                let name = store.verify(&device_id, &token).map(|d| d.name.clone());
                if name.is_some() {
                    store.touch(&device_id);
                    let _ = store.save(&state.paths);
                }
                name
            };
            match accepted {
                Some(name) => {
                    send(ws, ServerMessage::AuthOk {
                        server_name: state.config.device_name.clone(),
                        capabilities: state.capabilities(),
                    })
                    .await?;
                    Ok(Some((device_id, name)))
                }
                None => {
                    warn!("{addr}: authentication failed");
                    sleep(Duration::from_millis(500)).await; // slows down brute force
                    send(ws, ServerMessage::error(ErrorCode::AuthFailed, "unknown device, pair again")).await?;
                    Ok(None)
                }
            }
        }
        Ok(_) => {
            send(ws, ServerMessage::error(ErrorCode::AuthRequired, "send 'pair' or 'auth' first")).await?;
            Ok(None)
        }
        Err(err) => {
            send(ws, ServerMessage::error(ErrorCode::BadRequest, err)).await?;
            Ok(None)
        }
    }
}

async fn session(ws: &mut Ws, state: &State, device_id: &str) -> Result<()> {
    let mut clipboard_events = state.clipboard.as_ref().map(|c| c.subscribe());
    let mut revocation_tick = interval(REVOCATION_CHECK);
    revocation_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_activity = Instant::now();

    loop {
        tokio::select! {
            incoming = ws.next() => {
                let Some(message) = incoming else { return Ok(()) };
                let message = message?;
                last_activity = Instant::now();
                if let Message::Close(_) = message {
                    return Ok(());
                }
                match parse(message) {
                    None => {}
                    Some(Err(err)) => {
                        send(ws, ServerMessage::error(ErrorCode::BadRequest, err)).await?;
                    }
                    Some(Ok(command)) => {
                        if !dispatch(ws, state, device_id, command).await? {
                            return Ok(());
                        }
                    }
                }
            }
            event = async {
                match clipboard_events.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match event {
                    Ok(event) => {
                        if event.origin.as_deref() != Some(device_id) {
                            send(ws, ServerMessage::Clipboard { text: event.text }).await?;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => clipboard_events = None,
                }
            }
            _ = revocation_tick.tick() => {
                if last_activity.elapsed() > IDLE_TIMEOUT {
                    debug!("idle timeout");
                    return Ok(());
                }
                let still_trusted = DeviceStore::load(&state.paths)
                    .map(|s| s.contains(device_id))
                    .unwrap_or(true);
                if !still_trusted {
                    send(ws, ServerMessage::error(ErrorCode::Revoked, "this phone was removed from the computer")).await?;
                    return Ok(());
                }
            }
        }
    }
}

/// Executes one command. Returns false when the connection must be closed.
async fn dispatch(ws: &mut Ws, state: &State, device_id: &str, command: ClientMessage) -> Result<bool> {
    use ClientMessage as C;

    let input_result = |result: Option<Result<()>>| -> Option<ServerMessage> {
        match result {
            None => Some(ServerMessage::error(ErrorCode::Disabled, "input control is disabled or unavailable")),
            Some(Ok(())) => None,
            Some(Err(err)) => Some(ServerMessage::error(ErrorCode::BadRequest, format!("{err:#}"))),
        }
    };

    let reply: Option<ServerMessage> = match command {
        C::Pair { .. } | C::Auth { .. } => {
            Some(ServerMessage::error(ErrorCode::BadRequest, "already authenticated"))
        }
        C::Ping => Some(ServerMessage::Pong),

        C::ClipboardSet { text } => match &state.clipboard {
            None => Some(ServerMessage::error(ErrorCode::Disabled, "clipboard sync is disabled")),
            Some(_) if text.len() > MAX_CLIPBOARD_BYTES => {
                Some(ServerMessage::error(ErrorCode::TooLarge, "clipboard content is larger than 1 MiB"))
            }
            Some(clipboard) => {
                if clipboard.set(text, Some(device_id.to_string())).await {
                    None
                } else {
                    Some(ServerMessage::error(ErrorCode::Unavailable, "cannot write the computer clipboard"))
                }
            }
        },
        C::ClipboardGet => match &state.clipboard {
            None => Some(ServerMessage::error(ErrorCode::Disabled, "clipboard sync is disabled")),
            Some(clipboard) => Some(ServerMessage::Clipboard {
                text: clipboard.get().await.unwrap_or_default(),
            }),
        },

        C::MouseMove { dx, dy } => input_result(state.with_input(|i| i.move_by(dx, dy))),
        C::MouseButton { button, action } => input_result(state.with_input(|i| i.button(button, action))),
        C::Scroll { dx, dy } => input_result(state.with_input(|i| i.scroll(dx, dy))),
        C::Key { key, modifiers } => input_result(state.with_input(|i| i.key_combo(&key, &modifiers))),
        C::Text { text, terminal } => {
            if text.is_empty() {
                None
            } else if text.len() > MAX_CLIPBOARD_BYTES {
                Some(ServerMessage::error(ErrorCode::TooLarge, "text is larger than 1 MiB"))
            } else if state.input.is_none() {
                Some(ServerMessage::error(ErrorCode::Disabled, "input control is disabled or unavailable"))
            } else {
                match &state.clipboard {
                    None => Some(ServerMessage::error(ErrorCode::Disabled, "typing text needs clipboard sync enabled")),
                    Some(clipboard) => {
                        if clipboard.set(text, Some(device_id.to_string())).await {
                            sleep(Duration::from_millis(80)).await;
                            input_result(state.with_input(|i| i.paste(terminal)))
                        } else {
                            Some(ServerMessage::error(ErrorCode::Unavailable, "cannot write the computer clipboard"))
                        }
                    }
                }
            }
        }

        C::Power { action } => {
            if !state.config.power_control {
                Some(ServerMessage::error(ErrorCode::Disabled, "power control is disabled"))
            } else if let Err(err) = power::can_execute(action).await {
                Some(ServerMessage::error(ErrorCode::Unavailable, format!("{err:#}")))
            } else {
                info!("power action requested: {action:?}");
                send(ws, ServerMessage::PowerAck { action }).await?;
                ws.flush().await?;
                if action != PowerAction::Lock {
                    // Let the acknowledgement reach the phone before the session ends.
                    sleep(Duration::from_millis(400)).await;
                }
                match power::execute(action).await {
                    Ok(()) => None,
                    Err(err) => {
                        error!("power action failed: {err:#}");
                        Some(ServerMessage::error(ErrorCode::CommandFailed, format!("{err:#}")))
                    }
                }
            }
        }

        C::SystemInfo => Some(ServerMessage::SystemInfo {
            info: tokio::task::block_in_place(|| sysinfo::collect(&state.config.device_name)),
        }),

        C::Unpair => {
            {
                let _guard = state.devices_lock.lock().await;
                let mut store = DeviceStore::load(&state.paths)?;
                store.devices.retain(|d| d.id != device_id);
                store.save(&state.paths)?;
            }
            info!("device {device_id} unpaired itself");
            send(ws, ServerMessage::Unpaired).await?;
            return Ok(false);
        }
    };

    if let Some(reply) = reply {
        send(ws, reply).await?;
    }
    Ok(true)
}
