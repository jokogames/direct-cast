//! Global shortcuts, asked of Windows itself: they work whatever program is in front.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
    UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY};

use crate::hotkeys::{Action, Combo};

/// A press is noticed at most this late.
const GLANCE: Duration = Duration::from_millis(20);

pub enum Pressed {
    Do(Action),
    /// Another program holds these keys.
    Taken(Combo),
}

type Wanted = Vec<(Combo, Action)>;

/// Listens to the keyboard until dropped.
pub struct Hotkeys(Sender<Wanted>);

impl Hotkeys {
    pub fn new(tell: impl Fn(Pressed) + Send + 'static) -> Self {
        let (tx, rx) = channel();
        // Windows tells the thread that asked, so one thread does it all.
        std::thread::spawn(move || listen(&rx, tell));
        Self(tx)
    }

    /// Replaces the shortcuts listened to.
    pub fn set(&self, wanted: Wanted) {
        let _ = self.0.send(wanted);
    }
}

fn listen(changes: &Receiver<Wanted>, tell: impl Fn(Pressed)) {
    let mut held: Wanted = Vec::new();
    loop {
        // Nothing to look for: sleep until there is.
        let change = match held.is_empty() {
            true => changes.recv().map_err(|_| RecvTimeoutError::Disconnected),
            false => changes.recv_timeout(GLANCE),
        };
        match change {
            Ok(wanted) => {
                release(held.len());
                held = wanted;
                for (id, (combo, _)) in (0..).zip(&held) {
                    if !take(id, *combo) {
                        tell(Pressed::Taken(*combo));
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return release(held.len()),
        }
        let mut message = MSG::default();
        // SAFETY: `message` outlives the call, which only fills it.
        while unsafe { PeekMessageW(&mut message, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }.as_bool()
        {
            if let Some((_, action)) = held.get(message.wParam.0) {
                tell(Pressed::Do(action.clone()));
            }
        }
    }
}

fn take(id: i32, combo: Combo) -> bool {
    let Some(code) = combo.code() else {
        return false;
    };
    let mut modifiers: HOT_KEY_MODIFIERS = MOD_NOREPEAT;
    for (held, modifier) in [
        (combo.ctrl, MOD_CONTROL),
        (combo.alt, MOD_ALT),
        (combo.shift, MOD_SHIFT),
    ] {
        if held {
            modifiers |= modifier;
        }
    }
    // SAFETY: plain numbers, for this thread.
    unsafe { RegisterHotKey(None, id, modifiers, code) }.is_ok()
}

fn release(n: usize) {
    for id in 0..n as i32 {
        // Those another program held were never ours: failing is fine.
        // SAFETY: plain numbers, for this thread.
        let _ = unsafe { UnregisterHotKey(None, id) };
    }
}
