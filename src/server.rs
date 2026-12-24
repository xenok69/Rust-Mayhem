//! Opens Roblox in the player's private server.

use anyhow::{Context, Result, bail};
use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

/// Where a private server link leads. There is no `Debug`, because anyone who has the link can
/// join the server, so it must not end up in a message.
pub struct PrivateServer {
    /// For Roblox itself, so that no browser has to open.
    address: String,
}

impl PrivateServer {
    /// Understands both kinds of links that Roblox made so far. Same rule as in main.js.
    ///
    /// The address is put together from checked parts, so nothing else in the link gets through.
    pub fn from_link(link: &str) -> Result<Self> {
        const WRONG: &str = "this is not a link to a private server";
        let link = link.trim();
        let rest = link.strip_prefix("https://").context(WRONG)?;
        let rest = rest.split('#').next().unwrap_or_default();
        let (place, query) = rest.split_once('?').context(WRONG)?;
        let mut path = place.split('/').filter(|part| !part.is_empty());
        if !matches!(path.next(), Some("www.roblox.com" | "roblox.com")) {
            bail!(WRONG);
        }
        let mut path: Vec<&str> = path.collect();
        // A language, as in roblox.com/de/games.
        if path.len() > 1 && !matches!(path[0], "games" | "share" | "share-links") {
            path.remove(0);
        }
        let value = |name: &str| {
            let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
            let found = pairs.find(|(key, _)| key.eq_ignore_ascii_case(name));
            found.map_or("", |(_, value)| value)
        };
        let is_code = |code: &str| {
            let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
            !code.is_empty() && code.chars().all(allowed)
        };
        let address = match path[..] {
            // What Roblox hands out now. Its own website opens them with this address.
            ["share" | "share-links"] => {
                let code = value("code");
                if !is_code(code) || !value("type").eq_ignore_ascii_case("server") {
                    bail!(WRONG);
                }
                format!("roblox://navigation/share_links?code={code}&type=Server")
            }
            // The older ones. See https://create.roblox.com/docs/production/promotion/deeplinks
            ["games", id, ..] => {
                let code = value("privateServerLinkCode");
                let is_id = !id.is_empty() && id.chars().all(|c| c.is_ascii_digit());
                if !is_id || !is_code(code) {
                    bail!(WRONG);
                }
                format!("roblox://placeId={id}&linkCode={code}")
            }
            _ => bail!(WRONG),
        };
        Ok(Self { address })
    }

    /// Returns right after handing over to Roblox, which then takes a while to load.
    pub fn open(&self) -> Result<()> {
        // Windows would otherwise ask the player which app to use.
        if !roblox_is_installed() {
            bail!("Roblox is not installed");
        }
        let address: Vec<u16> = self.address.encode_utf16().chain([0]).collect();
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("open"),
            lpFile: PCWSTR(address.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut info) }.context("Roblox could not be opened")
    }
}

/// Whether some program opens `roblox://` addresses.
fn roblox_is_installed() -> bool {
    let key = w!(r"roblox\shell\open\command");
    let result = unsafe {
        RegGetValueW(
            HKEY_CLASSES_ROOT,
            key,
            None,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
    };
    result.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(link: &str) -> Option<String> {
        PrivateServer::from_link(link).ok().map(|s| s.address)
    }

    #[test]
    fn understands_both_kinds_of_links() {
        let share = "roblox://navigation/share_links?code=0a1b2c3d&type=Server";
        for link in [
            "https://www.roblox.com/share?code=0a1b2c3d&type=Server",
            " https://roblox.com/share-links?type=Server&code=0a1b2c3d#top ",
            "https://www.roblox.com/de/share?code=0a1b2c3d&type=server",
        ] {
            assert_eq!(address(link).as_deref(), Some(share), "{link}");
        }
        let older = "roblox://placeId=123456&linkCode=98-76_ab";
        for link in [
            "https://www.roblox.com/games/123456/Block-Mayhem?privateServerLinkCode=98-76_ab",
            "https://www.roblox.com/de/games/123456?x=1&privateServerLinkCode=98-76_ab",
        ] {
            assert_eq!(address(link).as_deref(), Some(older), "{link}");
        }
    }

    #[test]
    fn refuses_everything_else() {
        for link in [
            "",
            "calc.exe",
            "roblox://placeId=1",
            "http://www.roblox.com/share?code=1&type=Server",
            "https://www.roblox.com.example.com/share?code=1&type=Server",
            "https://example.com/share?code=1&type=Server",
            "https://www.roblox.com/share?code=1&type=ExperienceInvite",
            "https://www.roblox.com/share?code=&type=Server",
            "https://www.roblox.com/share?code=1%22%20-x&type=Server",
            "https://www.roblox.com/share?code=1\" --x&type=Server",
            "https://www.roblox.com/games/123456/Block-Mayhem",
            "https://www.roblox.com/games/abc?privateServerLinkCode=1",
            "https://www.roblox.com/games?privateServerLinkCode=1",
        ] {
            assert_eq!(address(link), None, "{link}");
        }
    }
}
