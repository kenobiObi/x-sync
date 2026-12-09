//! Clipboard watcher/writer running on a dedicated thread.
//!
//! `arboard` uses the Wayland data-control protocol when the compositor supports it
//! (KDE Plasma, wlroots...) and falls back to X11/XWayland otherwise (GNOME), so it works
//! on X11 and Wayland sessions alike. The clipboard object lives on one thread for its
//! whole lifetime because on X11 the owner must stay alive to serve the content.

use sha2::{Digest, Sha256};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot};
use tracing::{debug, info, warn};

/// Maximum text size synchronized (bytes).
pub const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ClipboardEvent {
    pub text: String,
    /// Device that produced this content (None = changed on the computer itself).
    pub origin: Option<String>,
}

enum Command {
    Set {
        text: String,
        origin: Option<String>,
        done: oneshot::Sender<bool>,
    },
    Get {
        reply: oneshot::Sender<Option<String>>,
    },
}

#[derive(Clone)]
pub struct ClipboardHandle {
    commands: mpsc::Sender<Command>,
    events: broadcast::Sender<ClipboardEvent>,
}

fn digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

impl ClipboardHandle {
    /// Starts the clipboard thread. `poll_ms` is the change detection interval.
    pub fn start(poll_ms: u64) -> Self {
        let (commands, rx) = mpsc::channel::<Command>();
        let (events, _) = broadcast::channel::<ClipboardEvent>(32);
        let events_thread = events.clone();
        std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || run(rx, events_thread, Duration::from_millis(poll_ms)))
            .expect("cannot spawn the clipboard thread");
        Self { commands, events }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ClipboardEvent> {
        self.events.subscribe()
    }

    /// Replaces the computer clipboard. Returns true on success.
    pub async fn set(&self, text: String, origin: Option<String>) -> bool {
        let (done, wait) = oneshot::channel();
        if self.commands.send(Command::Set { text, origin, done }).is_err() {
            return false;
        }
        wait.await.unwrap_or(false)
    }

    pub async fn get(&self) -> Option<String> {
        let (reply, wait) = oneshot::channel();
        self.commands.send(Command::Get { reply }).ok()?;
        wait.await.ok().flatten()
    }
}

fn open_clipboard() -> Option<arboard::Clipboard> {
    match arboard::Clipboard::new() {
        Ok(clipboard) => Some(clipboard),
        Err(err) => {
            warn!("clipboard unavailable for now: {err}");
            None
        }
    }
}

fn read_text(clipboard: &mut arboard::Clipboard) -> Option<String> {
    clipboard.get_text().ok().filter(|t| !t.is_empty())
}

fn run(rx: mpsc::Receiver<Command>, events: broadcast::Sender<ClipboardEvent>, poll: Duration) {
    let retry_every = Duration::from_secs(5);
    let mut clipboard: Option<arboard::Clipboard> = None;
    let mut last_open_attempt: Option<std::time::Instant> = None;
    // Hash of the last content seen or written, to detect changes and avoid echo loops.
    let mut last_digest: Option<[u8; 32]> = None;

    loop {
        if clipboard.is_none()
            && last_open_attempt.map_or(true, |t| t.elapsed() >= retry_every)
        {
            last_open_attempt = Some(std::time::Instant::now());
            clipboard = open_clipboard();
            if let Some(cb) = clipboard.as_mut() {
                info!("clipboard ready");
                last_digest = read_text(cb).map(|t| digest(&t));
            }
        }

        match rx.recv_timeout(poll) {
            Ok(Command::Set { text, origin, done }) => {
                let ok = match clipboard.as_mut() {
                    Some(cb) => match cb.set_text(text.clone()) {
                        Ok(()) => true,
                        Err(err) => {
                            warn!("cannot write the clipboard: {err}");
                            clipboard = None;
                            false
                        }
                    },
                    None => false,
                };
                if ok {
                    last_digest = Some(digest(&text));
                    // Forward to the other phones (the origin filters itself out).
                    let _ = events.send(ClipboardEvent { text, origin });
                }
                let _ = done.send(ok);
            }
            Ok(Command::Get { reply }) => {
                let text = clipboard.as_mut().and_then(read_text);
                let _ = reply.send(text);
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(cb) = clipboard.as_mut() {
                    if let Some(text) = read_text(cb) {
                        let current = digest(&text);
                        if last_digest != Some(current) {
                            last_digest = Some(current);
                            if text.len() <= MAX_CLIPBOARD_BYTES {
                                debug!("local clipboard changed ({} bytes)", text.len());
                                let _ = events.send(ClipboardEvent { text, origin: None });
                            } else {
                                debug!("clipboard content too large, not synchronized");
                            }
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}
