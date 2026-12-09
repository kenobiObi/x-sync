//! Virtual pointer and keyboard through the kernel uinput interface.
//!
//! uinput works below the display server, so it behaves the same on X11 and Wayland
//! (GNOME, KDE Plasma...). Access to /dev/uinput is granted to the logged-in user by the
//! udev rule shipped in packaging/60-remotelink-uinput.rules.

use crate::protocol::{ButtonAction, MouseButton};
use anyhow::{bail, Context, Result};
use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
use evdev::{AttributeSet, EventType, InputEvent, Key, RelativeAxisType};
use std::time::Duration;

/// One wheel notch in high-resolution units (kernel convention).
const HI_RES_PER_NOTCH: f64 = 120.0;
/// Upper bound for a single movement/scroll message (protects against bogus input).
const MAX_DELTA: f64 = 4000.0;

const MODIFIERS: &[(&str, Key)] = &[
    ("ctrl", Key::KEY_LEFTCTRL),
    ("shift", Key::KEY_LEFTSHIFT),
    ("alt", Key::KEY_LEFTALT),
    ("altgr", Key::KEY_RIGHTALT),
    ("super", Key::KEY_LEFTMETA),
];

/// Keys accepted from the phone. Letters are limited to C, V and X because they are at the
/// same physical place on QWERTY, AZERTY and QWERTZ layouts (copy / paste / cut shortcuts).
/// Any other text goes through `Text` (clipboard + paste) so every layout is supported.
const KEYS: &[(&str, Key)] = &[
    ("enter", Key::KEY_ENTER),
    ("backspace", Key::KEY_BACKSPACE),
    ("tab", Key::KEY_TAB),
    ("escape", Key::KEY_ESC),
    ("space", Key::KEY_SPACE),
    ("delete", Key::KEY_DELETE),
    ("insert", Key::KEY_INSERT),
    ("home", Key::KEY_HOME),
    ("end", Key::KEY_END),
    ("page_up", Key::KEY_PAGEUP),
    ("page_down", Key::KEY_PAGEDOWN),
    ("up", Key::KEY_UP),
    ("down", Key::KEY_DOWN),
    ("left", Key::KEY_LEFT),
    ("right", Key::KEY_RIGHT),
    ("f1", Key::KEY_F1),
    ("f2", Key::KEY_F2),
    ("f3", Key::KEY_F3),
    ("f4", Key::KEY_F4),
    ("f5", Key::KEY_F5),
    ("f6", Key::KEY_F6),
    ("f7", Key::KEY_F7),
    ("f8", Key::KEY_F8),
    ("f9", Key::KEY_F9),
    ("f10", Key::KEY_F10),
    ("f11", Key::KEY_F11),
    ("f12", Key::KEY_F12),
    ("super", Key::KEY_LEFTMETA),
    ("print_screen", Key::KEY_SYSRQ),
    ("menu", Key::KEY_COMPOSE),
    ("c", Key::KEY_C),
    ("v", Key::KEY_V),
    ("x", Key::KEY_X),
    // Media
    ("play_pause", Key::KEY_PLAYPAUSE),
    ("next", Key::KEY_NEXTSONG),
    ("previous", Key::KEY_PREVIOUSSONG),
    ("stop", Key::KEY_STOPCD),
    ("volume_up", Key::KEY_VOLUMEUP),
    ("volume_down", Key::KEY_VOLUMEDOWN),
    ("mute", Key::KEY_MUTE),
    ("brightness_up", Key::KEY_BRIGHTNESSUP),
    ("brightness_down", Key::KEY_BRIGHTNESSDOWN),
];

pub fn key_names() -> impl Iterator<Item = &'static str> {
    KEYS.iter().map(|(name, _)| *name)
}

fn lookup(table: &[(&str, Key)], name: &str) -> Option<Key> {
    let name = name.trim().to_ascii_lowercase();
    table.iter().find(|(n, _)| *n == name).map(|(_, k)| *k)
}

pub struct VirtualInput {
    pointer: VirtualDevice,
    keyboard: VirtualDevice,
    rem_x: f64,
    rem_y: f64,
    scroll_x: f64,
    scroll_y: f64,
    notch_x: i32,
    notch_y: i32,
}

impl VirtualInput {
    pub fn new() -> Result<Self> {
        let mut buttons = AttributeSet::<Key>::new();
        buttons.insert(Key::BTN_LEFT);
        buttons.insert(Key::BTN_RIGHT);
        buttons.insert(Key::BTN_MIDDLE);

        let mut axes = AttributeSet::<RelativeAxisType>::new();
        for axis in [
            RelativeAxisType::REL_X,
            RelativeAxisType::REL_Y,
            RelativeAxisType::REL_WHEEL,
            RelativeAxisType::REL_HWHEEL,
            RelativeAxisType::REL_WHEEL_HI_RES,
            RelativeAxisType::REL_HWHEEL_HI_RES,
        ] {
            axes.insert(axis);
        }

        let pointer = VirtualDeviceBuilder::new()
            .context("cannot open /dev/uinput (is the udev rule installed and the uinput module loaded?)")?
            .name("RemoteLink Pointer")
            .with_keys(&buttons)?
            .with_relative_axes(&axes)?
            .build()
            .context("cannot create the virtual pointer")?;

        let mut keys = AttributeSet::<Key>::new();
        for (_, key) in MODIFIERS.iter().chain(KEYS.iter()) {
            keys.insert(*key);
        }
        let keyboard = VirtualDeviceBuilder::new()?
            .name("RemoteLink Keyboard")
            .with_keys(&keys)?
            .build()
            .context("cannot create the virtual keyboard")?;

        // Give the compositor / libinput time to pick up the new devices.
        std::thread::sleep(Duration::from_millis(300));

        Ok(Self {
            pointer,
            keyboard,
            rem_x: 0.0,
            rem_y: 0.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            notch_x: 0,
            notch_y: 0,
        })
    }

    fn rel(axis: RelativeAxisType, value: i32) -> InputEvent {
        InputEvent::new(EventType::RELATIVE, axis.0, value)
    }

    fn key_event(key: Key, value: i32) -> InputEvent {
        InputEvent::new(EventType::KEY, key.code(), value)
    }

    pub fn move_by(&mut self, dx: f64, dy: f64) -> Result<()> {
        if !dx.is_finite() || !dy.is_finite() {
            bail!("invalid movement");
        }
        let x = self.rem_x + dx.clamp(-MAX_DELTA, MAX_DELTA);
        let y = self.rem_y + dy.clamp(-MAX_DELTA, MAX_DELTA);
        let (ix, iy) = (x.trunc(), y.trunc());
        self.rem_x = x - ix;
        self.rem_y = y - iy;
        let mut events = Vec::with_capacity(2);
        if ix != 0.0 {
            events.push(Self::rel(RelativeAxisType::REL_X, ix as i32));
        }
        if iy != 0.0 {
            events.push(Self::rel(RelativeAxisType::REL_Y, iy as i32));
        }
        if !events.is_empty() {
            self.pointer.emit(&events)?;
        }
        Ok(())
    }

    pub fn button(&mut self, button: MouseButton, action: ButtonAction) -> Result<()> {
        let key = match button {
            MouseButton::Left => Key::BTN_LEFT,
            MouseButton::Right => Key::BTN_RIGHT,
            MouseButton::Middle => Key::BTN_MIDDLE,
        };
        match action {
            ButtonAction::Press => self.pointer.emit(&[Self::key_event(key, 1)])?,
            ButtonAction::Release => self.pointer.emit(&[Self::key_event(key, 0)])?,
            ButtonAction::Click => self.click(key)?,
            ButtonAction::DoubleClick => {
                self.click(key)?;
                std::thread::sleep(Duration::from_millis(60));
                self.click(key)?;
            }
        }
        Ok(())
    }

    fn click(&mut self, key: Key) -> Result<()> {
        self.pointer.emit(&[Self::key_event(key, 1)])?;
        std::thread::sleep(Duration::from_millis(15));
        self.pointer.emit(&[Self::key_event(key, 0)])?;
        Ok(())
    }

    /// Smooth scrolling: high-resolution events plus legacy notches every 120 units.
    pub fn scroll(&mut self, dx: f64, dy: f64) -> Result<()> {
        if !dx.is_finite() || !dy.is_finite() {
            bail!("invalid scroll");
        }
        // Positive dy means "scroll down" for the phone, the kernel uses positive = up.
        let wheel = -dy.clamp(-100.0, 100.0) * HI_RES_PER_NOTCH + self.scroll_y;
        let hwheel = dx.clamp(-100.0, 100.0) * HI_RES_PER_NOTCH + self.scroll_x;
        let (iw, ih) = (wheel.trunc() as i32, hwheel.trunc() as i32);
        self.scroll_y = wheel - wheel.trunc();
        self.scroll_x = hwheel - hwheel.trunc();

        let mut events = Vec::with_capacity(4);
        if iw != 0 {
            events.push(Self::rel(RelativeAxisType::REL_WHEEL_HI_RES, iw));
            self.notch_y += iw;
            let notches = self.notch_y / HI_RES_PER_NOTCH as i32;
            if notches != 0 {
                events.push(Self::rel(RelativeAxisType::REL_WHEEL, notches));
                self.notch_y -= notches * HI_RES_PER_NOTCH as i32;
            }
        }
        if ih != 0 {
            events.push(Self::rel(RelativeAxisType::REL_HWHEEL_HI_RES, ih));
            self.notch_x += ih;
            let notches = self.notch_x / HI_RES_PER_NOTCH as i32;
            if notches != 0 {
                events.push(Self::rel(RelativeAxisType::REL_HWHEEL, notches));
                self.notch_x -= notches * HI_RES_PER_NOTCH as i32;
            }
        }
        if !events.is_empty() {
            self.pointer.emit(&events)?;
        }
        Ok(())
    }

    /// Presses `key` while holding `modifiers`, then releases everything in reverse order.
    pub fn key_combo(&mut self, key: &str, modifiers: &[String]) -> Result<()> {
        let main = lookup(KEYS, key).with_context(|| format!("unknown key '{key}'"))?;
        let mut held = Vec::with_capacity(modifiers.len());
        for name in modifiers {
            let modifier =
                lookup(MODIFIERS, name).with_context(|| format!("unknown modifier '{name}'"))?;
            if !held.contains(&modifier) {
                held.push(modifier);
            }
        }
        self.press_combo(&held, main)
    }

    fn press_combo(&mut self, modifiers: &[Key], main: Key) -> Result<()> {
        for m in modifiers {
            self.keyboard.emit(&[Self::key_event(*m, 1)])?;
        }
        let result = (|| -> Result<()> {
            self.keyboard.emit(&[Self::key_event(main, 1)])?;
            std::thread::sleep(Duration::from_millis(12));
            self.keyboard.emit(&[Self::key_event(main, 0)])?;
            Ok(())
        })();
        // Always release modifiers, even after an error, so no key stays stuck.
        for m in modifiers.iter().rev() {
            let _ = self.keyboard.emit(&[Self::key_event(*m, 0)]);
        }
        result
    }

    /// Paste shortcut used by `Text`: Ctrl+V, or Ctrl+Shift+V for terminals.
    pub fn paste(&mut self, terminal: bool) -> Result<()> {
        if terminal {
            self.press_combo(&[Key::KEY_LEFTCTRL, Key::KEY_LEFTSHIFT], Key::KEY_V)
        } else {
            self.press_combo(&[Key::KEY_LEFTCTRL], Key::KEY_V)
        }
    }
}
