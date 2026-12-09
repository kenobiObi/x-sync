//! Session and power management through systemd-logind (systemctl / loginctl).
//!
//! On Fedora, Debian and Ubuntu, polkit allows the user of the active local session to
//! suspend, hibernate, reboot and power off without a password; locking and logging out
//! only affect the user's own graphical session.

use crate::protocol::PowerAction;
use anyhow::{bail, Context, Result};
use tokio::process::Command;

async fn run(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .await
        .with_context(|| format!("cannot run {program}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "{program} {} failed: {}",
            args.join(" "),
            if stderr.is_empty() { output.status.to_string() } else { stderr }
        )
    }
}

/// logind id of the user's graphical session (works from a systemd user service too).
async fn graphical_session_id() -> Result<String> {
    if let Ok(id) = std::env::var("XDG_SESSION_ID") {
        if !id.trim().is_empty() {
            return Ok(id);
        }
    }
    // SAFETY: getuid never fails and has no side effects.
    let uid = unsafe { libc::getuid() }.to_string();
    let id = run("loginctl", &["show-user", &uid, "-p", "Display", "--value"]).await?;
    if id.is_empty() {
        bail!("no graphical session found for this user");
    }
    Ok(id)
}

fn desktop() -> String {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_uppercase()
}

async fn logout() -> Result<()> {
    let desktop = desktop();
    if desktop.contains("GNOME") {
        if run("gnome-session-quit", &["--logout", "--no-prompt"]).await.is_ok() {
            return Ok(());
        }
    } else if desktop.contains("KDE") {
        for qdbus in ["qdbus6", "qdbus-qt6", "qdbus", "qdbus-qt5"] {
            if run(qdbus, &["org.kde.Shutdown", "/Shutdown", "org.kde.Shutdown.logout"])
                .await
                .is_ok()
            {
                return Ok(());
            }
        }
    }
    // Generic fallback: ends the logind session (closes every application of the session).
    let id = graphical_session_id().await?;
    run("loginctl", &["terminate-session", &id]).await.map(|_| ())
}

/// Executes a power action. Must be called after the acknowledgement was sent for
/// actions that end the connection (logout, suspend, reboot, shutdown...).
pub async fn execute(action: PowerAction) -> Result<()> {
    match action {
        PowerAction::Lock => {
            let id = graphical_session_id().await?;
            run("loginctl", &["lock-session", &id]).await?;
        }
        PowerAction::Logout => logout().await?,
        PowerAction::Suspend => {
            run("systemctl", &["suspend"]).await?;
        }
        PowerAction::Hibernate => {
            run("systemctl", &["hibernate"]).await?;
        }
        PowerAction::Reboot => {
            run("systemctl", &["reboot"]).await?;
        }
        PowerAction::Shutdown => {
            run("systemctl", &["poweroff"]).await?;
        }
    }
    Ok(())
}

/// Checks whether an action is possible before acknowledging it.
pub async fn can_execute(action: PowerAction) -> Result<()> {
    let verb = match action {
        PowerAction::Suspend => "CanSuspend",
        PowerAction::Hibernate => "CanHibernate",
        PowerAction::Reboot => "CanReboot",
        PowerAction::Shutdown => "CanPowerOff",
        PowerAction::Lock | PowerAction::Logout => {
            graphical_session_id().await?;
            return Ok(());
        }
    };
    let answer = run(
        "busctl",
        &[
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            verb,
        ],
    )
    .await;
    match answer {
        // busctl prints: s "yes" | s "no" | s "challenge" | s "na"
        Ok(out) if out.contains("\"no\"") || out.contains("\"na\"") => {
            bail!("{verb}: not supported on this computer")
        }
        // "yes" / "challenge" or busctl unavailable: let systemctl decide.
        _ => Ok(()),
    }
}
