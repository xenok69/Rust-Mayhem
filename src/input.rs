//! Mouse and keyboard, always checked against the stop hotkey and window focus.

use crate::frame::{Frame, Point};
use crate::idle::{OWN_INPUT, SpaceHold};
use crate::screen::{self, Button, Screen};
use crate::window::{self, GameWindow};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    W,
    A,
    S,
    D,
    E,
    R,
    Space,
    Shift,
    /// Toggles shift lock in this game.
    Ctrl,
    Esc,
    Enter,
    /// Shows or hides the leaderboard.
    Tab,
    /// Zooms the camera in.
    I,
    /// Zooms the camera out.
    O,
}

impl Key {
    /// Keys a recorded route may contain.
    pub const WALKING: [Key; 8] = [
        Key::W,
        Key::A,
        Key::S,
        Key::D,
        Key::E,
        Key::Space,
        Key::Shift,
        Key::Ctrl,
    ];

    fn scan_code(self) -> u16 {
        match self {
            Key::Esc => 0x01,
            Key::Tab => 0x0F,
            Key::W => 0x11,
            Key::E => 0x12,
            Key::R => 0x13,
            Key::I => 0x17,
            Key::O => 0x18,
            Key::Enter => 0x1C,
            Key::Ctrl => 0x1D,
            Key::A => 0x1E,
            Key::S => 0x1F,
            Key::D => 0x20,
            Key::Shift => 0x2A,
            Key::Space => 0x39,
        }
    }

    pub fn is_down(self) -> bool {
        is_down(match self {
            Key::Esc => VK_ESCAPE,
            Key::W => VK_W,
            Key::E => VK_E,
            Key::R => VK_R,
            Key::Enter => VK_RETURN,
            Key::A => VK_A,
            Key::S => VK_S,
            Key::D => VK_D,
            Key::Shift => VK_SHIFT,
            Key::Ctrl => VK_CONTROL,
            Key::Space => VK_SPACE,
            Key::Tab => VK_TAB,
            Key::I => VK_I,
            Key::O => VK_O,
        })
    }
}

fn is_down(key: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(key.0 as i32) < 0 }
}

pub fn mouse_button_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2]
        .into_iter()
        .any(is_down)
}

/// F9 ends a route recording.
pub fn finish_key_down() -> bool {
    is_down(VK_F9)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    /// F1
    Start,
    /// F2, also to continue.
    Pause,
}

/// Reports every press of F1 and F2, forever. Only while Roblox or this app is in front,
/// because other programs use these keys too.
pub fn listen_for_hotkeys(pressed: impl Fn(Hotkey)) {
    let keys = [(VK_F1, Hotkey::Start), (VK_F2, Hotkey::Pause)];
    let mut were_down = keys.map(|(key, _)| is_down(key));
    loop {
        for ((key, hotkey), was_down) in keys.into_iter().zip(&mut were_down) {
            let down = is_down(key);
            if down && !*was_down && window::player_is_here() {
                pressed(hotkey);
            }
            *was_down = down;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// How the player stops or pauses a run. Stopped by F3 (in any window) or `set`. Once
/// stopped, it stays stopped; use a new one per run.
#[derive(Clone)]
pub struct Stop {
    stopped: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
}

impl Stop {
    /// Starts listening for F3.
    pub fn listen() -> Self {
        Self::listen_with(|| {})
    }

    /// The same, and reports F3 at once. The run itself takes a moment to end.
    pub fn listen_with(pressed: impl FnOnce() + Send + 'static) -> Self {
        let stop = Self {
            stopped: Arc::default(),
            paused: Arc::default(),
        };
        let flag = stop.clone();
        thread::spawn(move || {
            while !flag.is_set() {
                if is_down(VK_F3) {
                    flag.set();
                    return pressed();
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        stop
    }

    pub fn set(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
    pub fn is_set(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Pauses or continues. Returns whether it is paused now.
    pub fn toggle_pause(&self) -> bool {
        !self.paused.fetch_xor(true, Ordering::SeqCst)
    }
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }
}

/// The error for anything that the game itself interrupted: `Loading` or `Cutscene`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interrupted(pub Screen);

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self.0 {
            Screen::Loading => "a new world is loading",
            _ => "a cutscene is playing",
        })
    }
}

impl std::error::Error for Interrupted {}

/// How long a loading screen or cutscene may take.
const INTERRUPTION_TAKES: Duration = Duration::from_secs(180);

/// A loading screen or cutscene did not end, although the game was visible all the time.
#[derive(Debug)]
pub struct NeverCameBack;

impl fmt::Display for NeverCameBack {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("the game did not come back within three minutes")
    }
}

impl std::error::Error for NeverCameBack {}

/// The player is using another window, so the macro must keep its hands off.
#[derive(Debug)]
pub struct LostFocus;

impl fmt::Display for LostFocus {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Roblox lost focus, so the macro stopped")
    }
}

impl std::error::Error for LostFocus {}

/// The player paused the macro. Whatever was going on has to start again afterwards.
#[derive(Debug)]
pub struct Paused;

impl fmt::Display for Paused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("the macro is paused")
    }
}

impl std::error::Error for Paused {}

pub struct Input<'a> {
    pub window: &'a GameWindow,
    pub stop: Stop,
    held: Vec<Key>,
    /// Held while there is nothing to do. Every other action lets go of it first.
    pub(crate) space: SpaceHold,
    /// Whether the macro switched shift lock on and has not switched it off yet.
    shift_lock: bool,
    /// Set when a loading screen or cutscene was seen, so that whatever was going on ends.
    interrupted: Cell<Option<Interrupted>>,
    /// Set when a pause was noticed, for the same reason. Even a very short pause counts.
    paused: Cell<bool>,
}

/// Never leave the character walking, whatever ended the macro.
impl Drop for Input<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

impl<'a> Input<'a> {
    pub fn new(window: &'a GameWindow, stop: Stop) -> Self {
        Self {
            window,
            space: SpaceHold::new(*window, stop.clone()),
            stop,
            held: Vec::new(),
            shift_lock: false,
            interrupted: Cell::new(None),
            paused: Cell::new(false),
        }
    }

    /// Fails if the player stopped or paused the macro. Roblox does not need to be in front.
    pub fn check_player(&self) -> Result<()> {
        if self.stop.is_set() {
            bail!("stopped by hotkey");
        }
        if self.is_paused() {
            self.paused.set(true);
            bail!(Paused);
        }
        Ok(())
    }

    /// Whether the macro is paused, or was and `wait_while_paused` has not run since.
    pub fn is_paused(&self) -> bool {
        self.paused.get() || self.stop.is_paused()
    }

    /// Keeps its hands off everything until the player continues. Fails if they stop.
    pub fn wait_while_paused(&mut self) -> Result<()> {
        self.release();
        while self.stop.is_paused() {
            if self.stop.is_set() {
                bail!("stopped by hotkey");
            }
            thread::sleep(Duration::from_millis(50));
        }
        self.paused.set(false);
        // The game may have changed completely, so what was seen before does not count.
        self.interrupted.set(None);
        Ok(())
    }

    /// Lets go of every key and switches shift lock back off.
    pub fn release(&mut self) {
        self.release_keys();
        // Otherwise the next walk would start with shift lock on and toggle it off.
        if self.shift_lock && self.window.is_focused() {
            thread::sleep(Duration::from_millis(60));
            let _ = send_key(Key::Ctrl, true);
            thread::sleep(Duration::from_millis(60));
            let _ = send_key(Key::Ctrl, false);
            self.shift_lock = false;
        }
    }

    pub fn release_keys(&mut self) {
        self.space.release();
        for key in std::mem::take(&mut self.held) {
            let _ = send_key(key, false);
        }
    }

    /// Captures the game. Fails with `Interrupted` on a loading screen or in a cutscene,
    /// and so does every action after that until `wait_for_game`.
    pub fn look(&self) -> Result<(Frame, Screen)> {
        let seen = self.look_closely();
        // Holding space is for the main view only.
        if !matches!(seen, Ok((_, Screen::World))) {
            self.space.release();
        }
        seen
    }

    fn look_closely(&self) -> Result<(Frame, Screen)> {
        let frame = self.window.capture()?;
        let screen = screen::detect(&frame);
        if matches!(screen, Screen::Loading | Screen::Cutscene) {
            self.interrupted.set(Some(Interrupted(screen)));
            bail!(Interrupted(screen));
        }
        Ok((frame, screen))
    }

    /// Whether the player leaves room for holding space. Look at the screen before doing it.
    pub fn may_hold_space(&self) -> bool {
        self.space.is_allowed()
    }

    /// Holds space until anything else happens: the player uses the mouse or another window,
    /// the game leaves the main view, or the macro does something else.
    pub fn hold_space(&self) -> Result<()> {
        self.space.press()
    }

    /// Waits until a loading screen or cutscene is over. Roblox does not need to be in front.
    /// Fails with `NeverCameBack` if it takes too long.
    pub fn wait_for_game(&mut self) -> Result<()> {
        self.release_keys();
        self.interrupted.set(None);
        let end = Instant::now() + INTERRUPTION_TAKES;
        let mut known = 0;
        let mut was_minimized = false;
        // The screen has to be back for a moment, not just between two animations.
        while known < 4 {
            self.check_player()?;
            if !self.window.is_open() {
                bail!("Roblox was closed");
            }
            // The game may well be back already, but nobody can see that then.
            was_minimized |= self.window.is_minimized();
            if Instant::now() > end {
                if was_minimized {
                    bail!("Roblox was minimized during a loading screen or cutscene");
                }
                bail!(NeverCameBack);
            }
            thread::sleep(Duration::from_millis(500));
            known = match self.window.capture().map(|frame| screen::detect(&frame)) {
                Ok(Screen::World | Screen::UpgradeTree | Screen::CrateShop) => known + 1,
                _ => 0,
            };
        }
        // Only now, because the game may ignore the key for shift lock before this.
        let _ = self.window.focus();
        self.release();
        Ok(())
    }

    pub fn check(&self) -> Result<()> {
        self.check_player()?;
        if !self.window.is_focused() {
            bail!(LostFocus);
        }
        if let Some(interrupted) = self.interrupted.get() {
            bail!(interrupted);
        }
        Ok(())
    }

    pub fn wait(&self, ms: u64) -> Result<()> {
        self.wait_until(Instant::now() + Duration::from_millis(ms))
    }

    pub fn wait_until(&self, end: Instant) -> Result<()> {
        loop {
            self.check()?;
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            thread::sleep(left.min(Duration::from_millis(5)));
        }
    }

    pub fn key(&mut self, key: Key, down: bool) -> Result<()> {
        if down {
            self.space.release();
            self.check()?;
            self.held.push(key);
        } else {
            self.held.retain(|k| *k != key);
        }
        send_key(key, down)?;
        if key == Key::Ctrl && down {
            self.shift_lock = !self.shift_lock;
        }
        Ok(())
    }

    pub fn tap(&mut self, key: Key) -> Result<()> {
        self.hold(key, 60)
    }

    pub fn hold(&mut self, key: Key, ms: u64) -> Result<()> {
        self.key(key, true)?;
        self.wait(ms)?;
        self.key(key, false)
    }

    /// Moves the cursor out of the way, because hovering shows tooltips over the text.
    pub fn park_mouse(&self) -> Result<()> {
        self.space.release();
        self.check()?;
        let (w, h) = self.window.size()?;
        let (x, y) = self.window.to_desktop(w * 15 / 100, h * 85 / 100)?;
        move_mouse(x, y)?;
        self.wait(200)
    }

    /// Clicks a known button, but only if the current picture shows it is safe.
    pub fn click(&self, button: Button) -> Result<()> {
        self.check()?;
        screen::check_click(&self.look()?.0, button)?;
        self.click_at(button.screen(), button.point())
    }

    /// Clicks a point on an expected screen, never on a Robux button.
    pub fn click_at(&self, expected: Screen, point: Point) -> Result<()> {
        self.space.release();
        self.check()?;
        let (frame, screen) = self.look()?;
        if screen != expected {
            bail!("expected the {expected:?} screen, but this is {screen:?}");
        }
        screen::check_point(&frame, screen, point)?;

        let (x, y) = frame.to_pixels(point);
        let (x, y) = self.window.to_desktop(x, y)?;
        // Roblox needs to see the cursor arrive before it accepts a click.
        move_mouse(x - 4, y - 3)?;
        self.wait(40)?;
        move_mouse(x, y)?;
        self.wait(60)?;

        // The screen may have changed while the cursor was moving.
        screen::check_point(&self.look()?.0, expected, point)?;
        self.check()?;
        send_mouse(0, 0, MOUSEEVENTF_LEFTDOWN)?;
        thread::sleep(Duration::from_millis(50));
        send_mouse(0, 0, MOUSEEVENTF_LEFTUP)
    }

    /// Esc, R, Enter: respawns the character, which also realigns the camera.
    pub fn reset_character(&mut self, respawn_ms: u64) -> Result<()> {
        let screen = self.look()?.1;
        if screen != Screen::World {
            bail!("reset needs the main view, but this is {screen:?}");
        }
        for key in [Key::Esc, Key::R, Key::Enter] {
            self.tap(key)?;
            self.wait(450)?;
        }
        self.wait(respawn_ms)?;
        self.wait_for(Screen::World, 5000)
    }

    pub fn wait_for(&self, wanted: Screen, timeout_ms: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let screen = self.look()?.1;
            if screen == wanted {
                return Ok(());
            }
            if Instant::now() >= end {
                bail!("expected the {wanted:?} screen, but this is {screen:?}");
            }
            self.wait(100)?;
        }
    }
}

fn send(input: INPUT) -> Result<()> {
    if unsafe { SendInput(&[input], size_of::<INPUT>() as i32) } != 1 {
        bail!("Windows rejected the input");
    }
    Ok(())
}

pub(crate) fn send_key(key: Key, down: bool) -> Result<()> {
    let mut flags = KEYEVENTF_SCANCODE;
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wScan: key.scan_code(),
                dwFlags: flags,
                ..Default::default()
            },
        },
    })
}

fn send_mouse(dx: i32, dy: i32, flags: MOUSE_EVENT_FLAGS) -> Result<()> {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                dwFlags: flags,
                dwExtraInfo: OWN_INPUT,
                ..Default::default()
            },
        },
    })
}

/// Mouse input without any effect, other than being the latest input.
pub(crate) fn send_nothing() -> Result<()> {
    send_mouse(0, 0, MOUSE_EVENT_FLAGS(0))
}

#[cfg(test)]
pub(crate) fn scroll_for_test(source: usize) {
    let wheel = MOUSEINPUT {
        mouseData: 1, // Far less than a notch, but Windows ignores zero.
        dwFlags: MOUSEEVENTF_WHEEL,
        dwExtraInfo: source,
        ..Default::default()
    };
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: wheel },
    })
    .unwrap();
}

fn move_mouse(x: i32, y: i32) -> Result<()> {
    let metric = |m| unsafe { GetSystemMetrics(m) };
    let (left, top) = (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN));
    let (w, h) = (metric(SM_CXVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN));
    // SendInput wants 0..65535 across all monitors; aim for the pixel's center.
    let scaled = |v: i32, size: i32| ((v as f64 + 0.5) * 65536.0 / size as f64) as i32;
    send_mouse(
        scaled(x - left, w),
        scaled(y - top, h),
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_always_interrupts_the_task() {
        let window = GameWindow::missing();
        let stop = Stop::listen();
        let mut input = Input::new(&window, stop.clone());
        assert!(input.check_player().is_ok());

        assert!(stop.toggle_pause());
        assert!(input.check_player().unwrap_err().is::<Paused>());
        // Continuing is not enough: the task has to end first, and then start again.
        assert!(!stop.toggle_pause());
        assert!(input.check_player().unwrap_err().is::<Paused>());
        input.wait_while_paused().unwrap();
        assert!(input.check_player().is_ok());

        // Stopping also works during a pause.
        stop.toggle_pause();
        stop.set();
        assert!(input.wait_while_paused().is_err());
        assert!(!input.check_player().unwrap_err().is::<Paused>());
    }
}
