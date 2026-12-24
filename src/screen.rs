//! Which screen is showing, which buttons exist on it, and where never to click.

use crate::frame::{Frame, Point, Region, Rgb, close, pt, region, shop_pt, shop_region};
use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Normal play view with the HUD.
    World,
    UpgradeTree,
    CrateShop,
    /// A new world is loading. This can interrupt anything and moves the player to the spawn.
    Loading,
    /// Black bars at the top and bottom, after getting a rare block. Takes up to 30 s.
    Cutscene,
    /// Anything else. The macro must not click here.
    Unknown,
}

const EXIT_RED: Rgb = [235, 61, 67];
const POWERS_PINK: Rgb = [254, 144, 255];

pub fn is_green_button([r, g, b]: Rgb) -> bool {
    g > 200 && r > 110 && r < 215 && b < 150
}

/// The magenta used for Robux purchase buttons.
pub fn is_robux_pink([r, g, b]: Rgb) -> bool {
    r > 200 && b > 200 && g < 170
}

fn is_chevron_green([r, g, b]: Rgb) -> bool {
    g > 170 && r > 110 && b < 130 && g > r
}

/// The View All button. It gets darker towards the bottom, and in fullscreen it is a little
/// higher up than in a window.
fn is_view_all_blue([r, g, b]: Rgb) -> bool {
    r < 75 && (135..195).contains(&g) && b > 225
}

fn is_icon_blue([r, g, b]: Rgb) -> bool {
    b > 200 && g > 110 && r < 150
}

/// The page arrows stay put while the shop's side panels slide in and out.
fn has_page_arrows(frame: &Frame) -> bool {
    let brightest = |x| {
        frame
            .sample(shop_pt(x, 990.0))
            .into_iter()
            .max()
            .unwrap_or(0)
    };
    let is_white = |x| close(frame.sample(shop_pt(x, 990.0)), [255; 3], 25);
    is_white(873.0) && is_white(1127.0) && brightest(850.0) < 170 && brightest(1155.0) < 170
}

/// Whether the side panels of a crate page are fully in place, so they can be read.
pub fn crate_panels_ready(frame: &Frame) -> bool {
    [110.0, 460.0]
        .iter()
        .all(|&x| is_view_all_blue(frame.sample(shop_pt(x, 933.0))))
}

/// Three white boxes jump up and down above the "Loading ..." line.
fn is_loading(frame: &Frame) -> bool {
    let is_box = |[r, g, b]: Rgb| r.min(g).min(b) > 185 && r.max(g).max(b) - r.min(g).min(b) < 30;
    let has_box =
        |x: &&f32| frame.fraction(region(*x - 10.0, 880.0, *x + 10.0, 1000.0), is_box) > 0.12;
    // One of them may be high up in its jump.
    let boxes = [946.0, 1005.0, 1065.0].iter().filter(has_box).count();
    // White letters with a thick black outline, across the middle of the screen.
    let line = region(790.0, 1012.0, 1210.0, 1046.0);
    let letters = frame.fraction(line, |c| c.iter().all(|&c| c > 215));
    let outline = frame.fraction(line, |c| c.iter().all(|&c| c < 45));
    boxes >= 2 && letters > 0.07 && outline > 0.15
}

/// Whether at least this share of both bars is black. Also true for a completely black
/// screen, which is how scenes fade in and out.
fn has_black_bars(frame: &Frame, share: f32) -> bool {
    let is_black = |c: Rgb| c.iter().all(|&c| c < 16);
    // Roblox's own buttons are in the top corners, so leave those out.
    let top = region(330.0, 3.0, 1900.0, 24.0);
    let bottom = region(330.0, 1040.0, 1900.0, 1061.0);
    frame.fraction(top, is_black) > share && frame.fraction(bottom, is_black) > share
}

pub fn detect(frame: &Frame) -> Screen {
    let is = |x, y, color| close(frame.sample(pt(x, y)), color, 30);

    if is(740.0, 945.0, EXIT_RED)
        && is(950.0, 945.0, EXIT_RED)
        && is(1040.0, 945.0, POWERS_PINK)
        && is(1270.0, 945.0, POWERS_PINK)
    {
        return Screen::UpgradeTree;
    }
    let shop = |x, y, color| close(frame.sample(shop_pt(x, y)), color, 30);
    if shop(1910.0, 75.0, [245, 91, 93])
        && shop(1970.0, 130.0, [210, 42, 50])
        && has_page_arrows(frame)
    {
        return Screen::CrateShop;
    }
    // Before the main view, because its buttons may still show between the bars.
    if has_black_bars(frame, 0.9) {
        return Screen::Cutscene;
    }
    // HUD icons bob slightly, so measure how much of the area has the right color.
    // Only the left half of the arrow: a red badge can cover the right half.
    let upgrade = frame.fraction(region(976.0, 955.0, 1000.0, 1010.0), is_chevron_green);
    let shop = frame.fraction(frame.menu(22.0, 370.0, 96.0, 428.0), is_icon_blue);
    if upgrade > 0.25 && shop > 0.15 {
        return Screen::World;
    }
    if is_loading(frame) {
        return Screen::Loading;
    }
    // Glowing blocks shine over the bars. Dark worlds are partly black too, but those show
    // the main view.
    if has_black_bars(frame, 0.5) {
        return Screen::Cutscene;
    }
    Screen::Unknown
}

/// Whether the Upgrade button on the main view shows a red notification badge.
pub fn upgrade_badge(frame: &Frame) -> bool {
    let is_red = |[r, g, b]: Rgb| r > 180 && g < 80 && b < 100;
    frame.fraction(region(1008.0, 942.0, 1040.0, 976.0), is_red) > 0.3
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Button {
    OpenTree,
    TreeExit,
    CrateNext,
    CratePrev,
    CrateBuy,
    CrateClaim,
    CrateClose,
}

impl Button {
    pub const ALL: [Button; 7] = [
        Button::OpenTree,
        Button::TreeExit,
        Button::CrateNext,
        Button::CratePrev,
        Button::CrateBuy,
        Button::CrateClaim,
        Button::CrateClose,
    ];

    pub fn screen(self) -> Screen {
        match self {
            Button::OpenTree => Screen::World,
            Button::TreeExit => Screen::UpgradeTree,
            _ => Screen::CrateShop,
        }
    }

    pub fn point(self) -> Point {
        match self {
            Button::OpenTree => pt(998.0, 985.0),
            Button::TreeExit => pt(845.0, 945.0),
            Button::CrateNext => shop_pt(1127.0, 990.0),
            Button::CratePrev => shop_pt(873.0, 990.0),
            Button::CrateBuy => shop_pt(1706.0, 632.0),
            // Left of the middle, away from the Robux buttons on the right.
            Button::CrateClaim => shop_pt(1640.0, 622.0),
            Button::CrateClose => shop_pt(1940.0, 100.0),
        }
    }
}

/// Areas that cost real money. No click may ever land in one. They are a little larger than
/// the buttons, which are bigger in fullscreen.
pub fn robux_zones(screen: Screen) -> &'static [Region] {
    const CRATE_SHOP: &[Region] = &[
        shop_region(1484.0, 712.0, 1925.0, 802.0), // buy this crate with Robux
        shop_region(364.0, 176.0, 572.0, 252.0),   // restock now with Robux
        // Skip and Luck Boost buttons. These are green and blue as well as pink.
        shop_region(1760.0, 520.0, 1925.0, 812.0),
    ];
    match screen {
        Screen::CrateShop => CRATE_SHOP,
        _ => &[],
    }
}

/// The last check before any click. `Err` means: do not click.
pub fn check_click(frame: &Frame, button: Button) -> Result<()> {
    let screen = detect(frame);
    if screen != button.screen() {
        bail!(
            "{button:?} needs the {:?} screen, but this is {screen:?}",
            button.screen()
        );
    }
    check_point(frame, screen, button.point())?;
    if button == Button::CrateClaim && !is_claim_button(frame) {
        bail!("there is no Claim Worker button here");
    }
    if button == Button::CrateBuy {
        // Both ends of the pill must be gem-button green, not grey (sold out) or pink.
        for x in [1540.0, 1880.0] {
            let color = frame.sample(shop_pt(x, 632.0));
            if !is_green_button(color) {
                bail!("the gem Buy button is not green here (found {color:?}); it may be sold out");
            }
        }
    }
    Ok(())
}

/// Claim Worker and Buy look alike, but only Buy has the wide Robux button below it.
pub fn is_claim_button(frame: &Frame) -> bool {
    let green = |x| is_green_button(frame.sample(shop_pt(x, 622.0)));
    let pink = |x| is_robux_pink(frame.sample(shop_pt(x, 757.0)));
    green(1540.0) && green(1880.0) && !pink(1540.0) && !pink(1640.0)
}

pub fn check_point(frame: &Frame, screen: Screen, p: Point) -> Result<()> {
    if robux_zones(screen).iter().any(|z| z.contains(p)) {
        bail!("({}, {}) is inside a Robux button", p.x, p.y);
    }
    // Catches a Robux button that moved, for example at another aspect ratio.
    let around = Region::around(p, 40.0, 14.0);
    if frame.fraction(around, is_robux_pink) > 0.3 {
        bail!("({}, {}) looks like a Robux button", p.x, p.y);
    }
    Ok(())
}
