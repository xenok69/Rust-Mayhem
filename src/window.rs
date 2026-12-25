//! Finds the Roblox window and takes pictures of it.

use crate::frame::Frame;
use crate::input;
use anyhow::{Context, Result, bail};
use image::{Rgb, RgbImage};
use std::ffi::c_void;
use std::thread::sleep;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PWSTR};

const GAME_EXE: &str = "RobloxPlayerBeta.exe";

#[derive(Clone, Copy)]
pub struct GameWindow {
    hwnd: HWND,
}

// Windows allows using a window handle from any thread.
unsafe impl Send for GameWindow {}
unsafe impl Sync for GameWindow {}

/// Makes Windows report real pixels instead of scaled ones. Call once at startup.
pub fn use_real_pixels() {
    // Fails only if already set, which is fine.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Shows or hides one of our own windows. Showing it the usual way would also give it the
/// focus, and the macro stops when Roblox loses that.
pub fn show_without_focus(hwnd: *mut c_void, visible: bool) {
    let command = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
    // Fails only if the window is already gone.
    let _ = unsafe { ShowWindowAsync(HWND(hwnd), command) };
}

/// Puts one of our own windows back above all others, including those that also want to be
/// on top. Neither shows nor focuses it.
pub fn keep_on_top(hwnd: *mut c_void) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    // Fails only if the window is already gone.
    let _ = unsafe { SetWindowPos(HWND(hwnd), Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
}

/// An icon for the title bar and the taskbar, each in its own size.
pub struct WindowIcon {
    small: HICON,
    big: HICON,
}

// Windows allows using an icon from any thread.
unsafe impl Send for WindowIcon {}
unsafe impl Sync for WindowIcon {}

impl WindowIcon {
    /// From a whole .ico file with PNG pictures. Never freed, so load each one only once.
    pub fn load(ico: &[u8]) -> Result<Self> {
        let load = |metric| {
            let size = unsafe { GetSystemMetricsForDpi(metric, GetDpiForSystem()) };
            let picture = ico_picture(ico, size as u32).context("the icon is damaged")?;
            let version = 0x0003_0000; // Windows wants exactly this.
            let icon = unsafe {
                CreateIconFromResourceEx(picture, true, version, size, size, LR_DEFAULTCOLOR)
            };
            icon.context("the icon could not be loaded")
        };
        Ok(Self {
            small: load(SM_CXSMICON)?,
            big: load(SM_CXICON)?,
        })
    }

    /// Gives this icon to one of our own windows.
    pub fn show(&self, hwnd: *mut c_void) {
        for (kind, icon) in [(ICON_SMALL, self.small), (ICON_BIG, self.big)] {
            let (kind, icon) = (WPARAM(kind as usize), LPARAM(icon.0 as isize));
            // Without waiting for the window, because that may be waiting for this thread.
            // Fails only if the window is already gone.
            let _ = unsafe { PostMessageW(Some(HWND(hwnd)), WM_SETICON, kind, icon) };
        }
    }
}

/// The smallest picture in an .ico file that is at least this wide, or else the widest.
fn ico_picture(ico: &[u8], size: u32) -> Option<&[u8]> {
    let count = u16::from_le_bytes(ico.get(4..6)?.try_into().ok()?);
    let entries = ico.get(6..)?.chunks_exact(16).take(count.into());
    let width = |entry: &&[u8]| if entry[0] == 0 { 256 } else { entry[0].into() };
    let entry = (entries.clone())
        .filter(|entry| width(entry) >= size)
        .min_by_key(width)
        .or_else(|| entries.max_by_key(width))?;
    let number = |at: usize| Some(u32::from_le_bytes(entry[at..at + 4].try_into().ok()?) as usize);
    let (length, start) = (number(8)?, number(12)?);
    ico.get(start..start.checked_add(length)?)
}

unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
    let list = unsafe { &mut *(list.0 as *mut Vec<HWND>) };
    list.push(hwnd);
    true.into()
}

fn exe_name(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
        let path = String::from_utf16_lossy(&path[..len as usize]);
        path.rsplit('\\').next().map(str::to_string)
    }
}

/// Whether the player is using Roblox or one of our own windows right now.
pub fn player_is_here() -> bool {
    let window = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid == std::process::id() || exe_name(window).is_some_and(|n| n.eq_ignore_ascii_case(GAME_EXE))
}

impl GameWindow {
    /// Stands in for the game where a test needs one. Nothing can be done with it.
    #[cfg(test)]
    pub fn missing() -> Self {
        Self {
            hwnd: HWND::default(),
        }
    }

    #[cfg(test)]
    pub fn for_test(hwnd: HWND) -> Self {
        Self { hwnd }
    }

    #[cfg(test)]
    pub fn minimize_for_test(&self) {
        let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWMINNOACTIVE) };
    }

    pub fn find() -> Result<Self> {
        let mut all: Vec<HWND> = Vec::new();
        unsafe { EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize))? };
        all.into_iter()
            .filter(|&h| unsafe { IsWindowVisible(h) }.as_bool())
            .filter(|&h| exe_name(h).is_some_and(|n| n.eq_ignore_ascii_case(GAME_EXE)))
            .map(|hwnd| Self { hwnd })
            .find(|w| unsafe { IsIconic(w.hwnd) }.as_bool() || w.size().is_ok_and(|s| s.0 > 200))
            .context("Roblox is not running")
    }

    pub fn size(&self) -> Result<(i32, i32)> {
        let mut r = RECT::default();
        unsafe { GetClientRect(self.hwnd, &mut r)? };
        Ok((r.right, r.bottom))
    }

    /// Converts a pixel inside the window to a desktop pixel.
    pub fn to_desktop(&self, x: i32, y: i32) -> Result<(i32, i32)> {
        let mut p = POINT { x, y };
        if !unsafe { ClientToScreen(self.hwnd, &mut p) }.as_bool() {
            bail!("could not locate the Roblox window");
        }
        Ok((p.x, p.y))
    }

    /// The desktop pixel in the middle of the window.
    pub fn center(&self) -> Result<(i32, i32)> {
        let (w, h) = self.size()?;
        self.to_desktop(w / 2, h / 2)
    }

    pub fn is_focused(&self) -> bool {
        unsafe { GetForegroundWindow() == self.hwnd }
    }

    /// False once Roblox was closed, also if it only hides next to the clock.
    pub fn is_open(&self) -> bool {
        unsafe { IsWindow(Some(self.hwnd)).as_bool() && IsWindowVisible(self.hwnd).as_bool() }
    }

    /// Closes Roblox and waits until it is really gone. It gets a moment to close by itself,
    /// but it may hang, or only hide next to the clock.
    pub fn close(&self) -> Result<()> {
        const PATIENCE_MS: u32 = 5000;
        unsafe {
            let mut pid = 0;
            if GetWindowThreadProcessId(self.hwnd, Some(&mut pid)) == 0 {
                return Ok(()); // Already gone.
            }
            let process = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid)
                .context("could not close Roblox")?;
            // If this fails, the process is ended below.
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            let mut gone = WaitForSingleObject(process, PATIENCE_MS) == WAIT_OBJECT_0;
            if !gone {
                let _ = TerminateProcess(process, 0);
                gone = WaitForSingleObject(process, PATIENCE_MS) == WAIT_OBJECT_0;
            }
            let _ = CloseHandle(process);
            if !gone {
                bail!("could not close Roblox");
            }
        }
        Ok(())
    }

    /// A minimized window cannot be captured, but the game in it goes on.
    pub fn is_minimized(&self) -> bool {
        unsafe { IsIconic(self.hwnd) }.as_bool()
    }

    /// Brings Roblox to the front, even if the player is busy in another window.
    pub fn focus(&self) -> Result<()> {
        let minimized = self.is_minimized();
        if self.is_focused() && !minimized {
            return Ok(());
        }
        if minimized {
            let _ = unsafe { ShowWindowAsync(self.hwnd, SW_RESTORE) };
        }
        for attempt in 0..50 {
            if self.is_focused() && !self.is_minimized() {
                // A restored window also has to grow and draw itself again.
                sleep(Duration::from_millis(if minimized { 800 } else { 150 }));
                return Ok(());
            }
            if attempt % 10 == 0 {
                // Windows only lets a program do this if the latest input came from it.
                input::send_nothing()?;
                let _ = unsafe { SetForegroundWindow(self.hwnd) };
            }
            sleep(Duration::from_millis(20));
        }
        bail!("could not bring Roblox to the front; click its window and try again")
    }

    pub fn capture(&self) -> Result<Frame> {
        if self.is_minimized() {
            bail!("the Roblox window is minimized");
        }
        let (w, h) = self.size()?;
        if w <= 0 || h <= 0 {
            bail!("the Roblox window has no size");
        }
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, w, h);
            let previous = SelectObject(dc, bitmap.into());
            // 1 = client area only, 2 = include GPU-drawn content
            let printed = PrintWindow(self.hwnd, dc, PRINT_WINDOW_FLAGS(3)).as_bool();
            SelectObject(dc, previous);
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top row first
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let lines = GetDIBits(
                dc,
                bitmap,
                0,
                h as u32,
                Some(pixels.as_mut_ptr() as *mut c_void),
                &mut info,
                DIB_RGB_COLORS,
            );
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            if !printed || lines != h {
                bail!("capturing the Roblox window failed");
            }
        }
        Ok(Frame::new(RgbImage::from_fn(w as u32, h as u32, |x, y| {
            let i = (y as usize * w as usize + x as usize) * 4;
            Rgb([pixels[i + 2], pixels[i + 1], pixels[i]])
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_right_size_in_an_icon() {
        for ico in [
            &include_bytes!("../app/icons/icon.ico")[..],
            include_bytes!("../app/icons/icon-waiting.ico"),
            include_bytes!("../app/icons/icon-stopped.ico"),
        ] {
            for (size, expected) in [(16, 16), (17, 20), (32, 32), (100, 128), (999, 256)] {
                let picture = image::load_from_memory(ico_picture(ico, size).unwrap()).unwrap();
                assert_eq!(picture.width(), expected, "for {size}");
            }
            WindowIcon::load(ico).unwrap();
        }
        assert!(ico_picture(b"not an icon", 16).is_none());
    }
}
