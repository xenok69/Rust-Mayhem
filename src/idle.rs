//! Holds the space bar while the macro has nothing else to do, without getting in the
//! player's way.

use crate::input::{Key, Stop, mouse_button_down, send_key};
use crate::window::GameWindow;
use anyhow::{Context, Result};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

/// How long the player has to leave the mouse alone first. Moving it does not count.
const MOUSE_QUIET: Duration = Duration::from_secs(15);

/// Marks the macro's own mouse input, so that it is not mistaken for the player's.
pub const OWN_INPUT: usize = 0x4D61_7968;

/// When the player last clicked or scrolled, in any window. `None` while nobody watches.
static LAST_MOUSE_INPUT: Mutex<Option<Instant>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts noticing clicks and scrolling, until the program ends. Counts as mouse input
/// itself, because nobody knows what happened before.
pub fn watch_mouse() -> Result<()> {
    static WATCHING: Mutex<bool> = Mutex::new(false);
    let mut watching = lock(&WATCHING);
    if *watching {
        return Ok(());
    }
    let (started, result) = mpsc::channel();
    thread::spawn(move || {
        let hook = unsafe { GetModuleHandleW(None) }.and_then(|module| unsafe {
            SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), Some(module.into()), 0)
        });
        let is_watching = hook.is_ok();
        let _ = started.send(hook.map(drop));
        // Windows calls `on_mouse` while this thread waits for messages.
        let mut message = MSG::default();
        while is_watching && unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {}
    });
    result.recv()?.context("could not watch the mouse")?;
    *lock(&LAST_MOUSE_INPUT) = Some(Instant::now());
    *watching = true;
    Ok(())
}

/// Has to be quick, because the cursor waits for it.
unsafe extern "system" fn on_mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0 {
        let source = unsafe { (*(data.0 as *const MSLLHOOKSTRUCT)).dwExtraInfo };
        if is_player_input(message.0 as u32, source) {
            *lock(&LAST_MOUSE_INPUT) = Some(Instant::now());
        }
    }
    unsafe { CallNextHookEx(None, code, message, data) }
}

/// Buttons and the wheel count, moving does not.
fn is_player_input(message: u32, source: usize) -> bool {
    message != WM_MOUSEMOVE && source != OWN_INPUT
}

fn is_quiet(last_input: Option<Instant>, now: Instant) -> bool {
    last_input.is_some_and(|last| now.saturating_duration_since(last) >= MOUSE_QUIET)
}

/// The space bar, held down for as long as the player is not doing anything in the game.
#[derive(Clone)]
pub struct SpaceHold {
    window: GameWindow,
    stop: Stop,
    held: Arc<Mutex<bool>>,
}

impl SpaceHold {
    pub fn new(window: GameWindow, stop: Stop) -> Self {
        Self {
            window,
            stop,
            held: Arc::default(),
        }
    }

    /// Whether Roblox is in front and the player has left the mouse alone. Says nothing
    /// about the screen the game is on.
    pub fn is_allowed(&self) -> bool {
        self.window.is_focused()
            && !self.stop.is_set()
            && !self.stop.is_paused()
            // A long drag sends nothing between pressing and letting go.
            && !mouse_button_down()
            && is_quiet(*lock(&LAST_MOUSE_INPUT), Instant::now())
    }

    pub fn is_held(&self) -> bool {
        *lock(&self.held)
    }

    /// Presses space if that is allowed. From then on, another thread lets go the moment it
    /// is not, because reading the screen would keep this one busy for too long.
    pub fn press(&self) -> Result<()> {
        let mut held = lock(&self.held);
        if *held || !self.is_allowed() {
            return Ok(());
        }
        send_key(Key::Space, true)?;
        *held = true;
        let hold = self.clone();
        thread::spawn(move || {
            while hold.is_held() {
                thread::sleep(Duration::from_millis(10));
                // The player pressing space too ends the hold, so it has to start again.
                if !hold.is_allowed() || !Key::Space.is_down() {
                    hold.release();
                }
            }
        });
        Ok(())
    }

    /// Lets go. If Windows refuses, such as on the lock screen, the other thread tries again.
    pub fn release(&self) {
        let mut held = lock(&self.held);
        if *held && send_key(Key::Space, false).is_ok() {
            *held = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Input, scroll_for_test};
    use windows::core::{HSTRING, PCWSTR, w};

    #[test]
    fn only_clicks_and_scrolling_by_the_player_count() {
        for message in [WM_LBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_MOUSEWHEEL] {
            assert!(is_player_input(message, 0));
            assert!(!is_player_input(message, OWN_INPUT));
        }
        assert!(!is_player_input(WM_MOUSEMOVE, 0));
    }

    #[test]
    fn waits_until_the_mouse_was_left_alone() {
        let last = Instant::now();
        assert!(!is_quiet(Some(last), last));
        assert!(!is_quiet(Some(last), last + Duration::from_millis(14_900)));
        assert!(is_quiet(Some(last), last + Duration::from_secs(15)));
        assert!(!is_quiet(None, last), "not watching the mouse is not quiet");
    }

    #[test]
    fn never_presses_without_the_game_in_front() {
        let hold = SpaceHold::new(GameWindow::missing(), Stop::listen());
        hold.press().unwrap();
        assert!(!hold.is_held());
    }

    /// Takes the focus for a few seconds, so only by hand:
    /// `cargo test --lib -- --ignored real_window`
    #[test]
    #[ignore = "takes the focus"]
    fn holds_and_lets_go_in_a_real_window() {
        // Like the game, these handle their messages while the test is busy.
        let open = |title: PCWSTR| {
            let (opened, window) = mpsc::channel();
            let title = unsafe { title.to_string() }.unwrap();
            thread::spawn(move || {
                let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
                let hwnd = unsafe {
                    CreateWindowExW(
                        WS_EX_NOACTIVATE,
                        w!("STATIC"),
                        &HSTRING::from(title),
                        style,
                        80,
                        80,
                        420,
                        120,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .unwrap();
                opened.send(GameWindow::for_test(hwnd)).unwrap();
                let mut message = MSG::default();
                while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
                    unsafe { DispatchMessageW(&message) };
                }
            });
            window.recv().unwrap()
        };
        let pause = |ms| thread::sleep(Duration::from_millis(ms));
        let before = unsafe { GetForegroundWindow() };
        let game = open(w!("rust-mayhem test, closes by itself"));
        let other = open(w!("rust-mayhem test, other window"));
        pause(200);

        // Comes to the front from the background, also when minimized.
        assert!(!game.is_focused());
        game.minimize_for_test();
        pause(400);
        assert!(game.is_minimized());
        game.focus().unwrap();
        assert!(game.is_focused() && !game.is_minimized());

        watch_mouse().unwrap();
        let quiet = || *lock(&LAST_MOUSE_INPUT) = Instant::now().checked_sub(MOUSE_QUIET);
        let stop = Stop::listen();
        let input = Input::new(&game, stop.clone());

        // Too soon after mouse input.
        input.hold_space().unwrap();
        assert!(!input.space.is_held());

        // Scrolling lets go, the macro's own scrolling does not.
        quiet();
        input.hold_space().unwrap();
        pause(100);
        assert!(input.space.is_held() && Key::Space.is_down());
        scroll_for_test(OWN_INPUT);
        pause(100);
        assert!(input.space.is_held());
        scroll_for_test(0);
        pause(100);
        assert!(!input.space.is_held() && !Key::Space.is_down());

        // Another window lets go.
        quiet();
        input.hold_space().unwrap();
        pause(100);
        assert!(input.space.is_held());
        other.focus().unwrap();
        pause(50);
        assert!(!input.space.is_held() && !Key::Space.is_down());

        // So does stopping.
        game.focus().unwrap();
        quiet();
        input.hold_space().unwrap();
        pause(100);
        assert!(input.space.is_held());
        stop.set();
        pause(100);
        assert!(!input.space.is_held() && !Key::Space.is_down());

        let _ = unsafe { SetForegroundWindow(before) };
    }
}
