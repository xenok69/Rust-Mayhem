//! Checks everything the macro reads against real screenshots of the game.

use image::imageops::{FilterType, crop_imm, replace, resize};
use rust_mayhem::banner::{self, Banner, Worker};
use rust_mayhem::bot::Event;
use rust_mayhem::config::Goal;
use rust_mayhem::frame::{Frame, shop_pt};
use rust_mayhem::hud::{self, CrateOffer, CratePage, Pin, PinsPanel, Requirement};
use rust_mayhem::ocr::Ocr;
use rust_mayhem::plan::{Choice, choose_upgrade};
use rust_mayhem::screen::{
    Button, Screen, check_click, check_point, detect, robux_zones, upgrade_badge,
};
use rust_mayhem::tree::{self, NodeState};
use rust_mayhem::watch::{Claims, Watcher};
use std::path::Path;
use std::time::{Duration, Instant};

fn load(name: &str) -> Frame {
    let frame = Frame::open(&Path::new("tests/fixtures").join(format!("{name}.webp"))).unwrap();
    match frame.image.width() {
        2000 => Frame::shrunk(frame.image),
        _ => frame,
    }
}

/// The same screenshot at the size of a maximized 1440p window.
fn at_1440p(frame: &Frame) -> Frame {
    let (w, h) = frame.image.dimensions();
    Frame::new(resize(
        &frame.image,
        2560,
        h * 2560 / w,
        FilterType::CatmullRom,
    ))
}

/// Every test picture is checked at its own size and at 1440p.
const SIZES: [fn(&Frame) -> Frame; 2] = [Frame::clone, at_1440p];

/// The crate shop as it looks in a maximized 1080p window. Roblox's top bar stays 58 pixels
/// high, and the shop fills what is left.
fn shop_at_1080p(frame: &Frame) -> Frame {
    const BAR: u32 = 58;
    let large = at_1440p(frame).image;
    let (w, h) = large.dimensions();
    let mut small = resize(&large, 1920, 1017, FilterType::CatmullRom);
    let shop = crop_imm(&large, 0, BAR, w, h - BAR).to_image();
    let shop = resize(&shop, 1920, 1017 - BAR, FilterType::CatmullRom);
    replace(&mut small, &shop, 0, BAR.into());
    Frame::new(small)
}

const SHOP_SIZES: [fn(&Frame) -> Frame; 3] = [Frame::clone, at_1440p, shop_at_1080p];

fn check_pins(frame: &Frame) {
    let pins = hud::pins(&Ocr::new().unwrap(), frame).unwrap();
    let names: Vec<_> = pins.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Arcane Luck I", "Moonlit Fortune II", "Heaven"]);

    let missing: Vec<Vec<_>> = pins
        .iter()
        .map(|p| {
            let missing = p.requirements.iter().filter(|r| !r.ready);
            missing.map(|r| r.name.as_str()).collect()
        })
        .collect();
    assert_eq!(missing[0], ["Moonrock"]);
    assert_eq!(
        missing[1],
        ["Amorphalus", "Borealis", "Glowshroom", "Lunar", "Astral"]
    );
    assert_eq!(missing[2], ["Helion"]);

    for pin in &pins {
        assert!(pin.consistent(), "{pin:#?}");
        assert!(!pin.can_buy());
    }
    let amount = |pin: usize, name: &str| {
        let r = pins[pin].requirements.iter().find(|r| r.name == name);
        r.unwrap().amount
    };
    assert_eq!(amount(0, "Moonrock"), Some((107.0, 120.0)));
    assert_eq!(amount(0, "Wisp"), Some((3.0, 1.0)));
    assert_eq!(amount(1, "Astral"), Some((72.0, 90.0)));
    assert_eq!(amount(2, "Godly"), Some((900.0, 125.0)));
}

#[test]
fn recognizes_each_screen() {
    for (name, screen) in [
        ("world", Screen::World),
        ("tree", Screen::UpgradeTree),
        ("crate_shop", Screen::CrateShop),
        ("crate_locked", Screen::CrateShop),
        ("live_leaving_tree", Screen::Unknown),
        ("loading", Screen::Loading),
        ("live_loading", Screen::Loading), // one box is high up in its jump
    ] {
        assert_eq!(detect(&load(name)), screen, "{name}");
        assert_eq!(detect(&at_1440p(&load(name))), screen);
    }
}

#[test]
fn recognizes_cutscenes() {
    // A real one, with a glowing block that shines over the top bar.
    assert_eq!(detect(&load("cutscene")), Screen::Cutscene);

    // Bars drawn on other pictures.
    let with_bars = |name: &str, height: u32| {
        let mut frame = load(name);
        let (w, h) = frame.image.dimensions();
        for (x, y, pixel) in frame.image.enumerate_pixels_mut() {
            let on_button = y < 50 && !(300..w - 90).contains(&x);
            if (y < height || y >= h - height) && !on_button {
                *pixel = image::Rgb([0; 3]);
            }
        }
        frame
    };
    for height in [60, 110, 150] {
        assert_eq!(detect(&with_bars("world", height)), Screen::Cutscene);
        assert_eq!(
            detect(&with_bars("live_leaving_tree", height)),
            Screen::Cutscene
        );
    }
    let black = Frame::new(image::RgbImage::new(2000, 1064));
    assert_eq!(detect(&black), Screen::Cutscene, "fading in or out");
    let gray = Frame::new(image::RgbImage::from_pixel(2000, 1064, image::Rgb([60; 3])));
    assert_eq!(detect(&gray), Screen::Unknown);
}

#[test]
fn reads_pins() {
    check_pins(&load("world"));
}

#[test]
fn reads_pins_at_1440p() {
    check_pins(&at_1440p(&load("world")));
}

#[test]
fn reads_wallet() {
    let wallet = hud::wallet(&Ocr::new().unwrap(), &load("world")).unwrap();
    assert_eq!(wallet, (Some(9_019_000.0), Some(150_320.0)));
}

#[test]
fn reads_crate_offer() {
    let expected = CrateOffer {
        name: "Uncommon Crate".into(),
        open_seconds: Some(300),
        price: Some(750.0),
        buyable: true,
        page: Some((1, 6)),
        restock_seconds: Some(526),
        gems: Some(150_320.0),
    };
    let shop = load("crate_shop");
    let ocr = Ocr::new().unwrap();
    assert_eq!(hud::crate_offer(&ocr, &shop).unwrap(), expected);
    assert_eq!(hud::crate_offer(&ocr, &at_1440p(&shop)).unwrap(), expected);
    assert_eq!(
        hud::crate_offer(&ocr, &shop_at_1080p(&shop)).unwrap(),
        expected
    );
}

#[test]
fn reads_upgrade_tree() {
    let nodes = tree::scan(&load("tree"));
    let count = |state| nodes.iter().filter(|n| n.state == state).count();
    // Arcane Luck I, Heaven, Moonlit Fortune II, Enchanted Rate III
    let mut available: Vec<_> = nodes
        .iter()
        .filter(|n| n.state == NodeState::Available)
        .map(|n| (n.q, n.r))
        .collect();
    available.sort();
    assert_eq!(available, [(-7, -5), (-3, -5), (5, -1), (6, -8)]);
    assert_eq!(count(NodeState::Hidden), 4);
    assert_eq!(count(NodeState::SubTree), 6);
    // Fog, Rain, Hell, Void, Day/Night, Arctic, Glitch
    assert_eq!(count(NodeState::OwnedBiome), 7);
}

#[test]
fn never_clicks_robux() {
    let shop = load("crate_shop");
    for frame in SHOP_SIZES.map(|scale| scale(&shop)) {
        let frame = &frame;
        assert!(check_click(frame, Button::CrateBuy).is_ok());
        // The Robux price and "Now 32" buttons.
        for (x, y) in [(1706.0, 757.0), (1520.0, 757.0), (465.0, 207.0)] {
            let p = shop_pt(x, y);
            assert!(check_point(frame, Screen::CrateShop, p).is_err());
        }
        // Even without the zone list, the pink itself must be refused.
        assert!(check_point(frame, Screen::World, shop_pt(1600.0, 757.0)).is_err());
    }
    for button in Button::ALL {
        let zones = robux_zones(button.screen());
        assert!(!zones.iter().any(|z| z.contains(button.point())));
    }
}

#[test]
fn refuses_clicks_on_the_wrong_screen() {
    for (name, screen) in [
        ("world", Screen::World),
        ("tree", Screen::UpgradeTree),
        ("crate_shop", Screen::CrateShop),
    ] {
        let frame = load(name);
        for button in Button::ALL {
            // This page sells a crate, so there is nothing to claim.
            let expected = button.screen() == screen && button != Button::CrateClaim;
            assert_eq!(check_click(&frame, button).is_ok(), expected, "{button:?}");
        }
    }
}

#[test]
fn refuses_buy_when_the_button_is_not_green() {
    let mut shop = load("crate_shop");
    for y in 598..668 {
        for x in 1510..1904 {
            shop.image.put_pixel(x, y, image::Rgb([120, 120, 120]));
        }
    }
    assert!(check_click(&shop, Button::CrateBuy).is_err());
    assert!(
        !hud::crate_offer(&Ocr::new().unwrap(), &shop)
            .unwrap()
            .buyable
    );
}

/// Captured by the macro itself at 2560x1372, in fog, with a badge on Upgrade.
#[test]
fn reads_a_live_capture_with_badge() {
    let frame = Frame::open(Path::new("tests/fixtures/world_badge.png")).unwrap();
    assert_eq!(detect(&frame), Screen::World);
    assert!(upgrade_badge(&frame));
    assert!(!upgrade_badge(&load("world")));
    assert!(check_click(&frame, Button::OpenTree).is_ok());

    let ocr = Ocr::new().unwrap();
    assert_eq!(
        hud::wallet(&ocr, &frame).unwrap(),
        (Some(9_204_000.0), Some(152_740.0))
    );
    let pins = hud::pins(&ocr, &frame).unwrap();
    assert_eq!(pins.len(), 3);
    for pin in &pins {
        assert!(pin.consistent(), "{pin:#?}");
    }
    let r = &pins[0].requirements;
    assert_eq!(
        (r[0].name.as_str(), r[0].amount),
        ("Money", Some((9_200_000.0, 160_000.0)))
    );
    assert_eq!(
        (r[5].name.as_str(), r[5].amount),
        ("Moonrock", Some((113.0, 120.0)))
    );
}

#[test]
fn finds_the_tree_node_of_each_pin() {
    let ocr = Ocr::new().unwrap();
    let tree = load("tree");
    let nodes = tree::scan(&tree);
    let find = |pin: &Pin| -> Vec<_> {
        let shows = |n: &&tree::Node| tree::shows_pin(&ocr, &tree, n.point(), 1.0, pin).unwrap();
        nodes.iter().filter(shows).map(|n| (n.q, n.r)).collect()
    };
    let pins = hud::pins(&ocr, &load("world")).unwrap();
    assert_eq!(find(&pins[0]), [(-7, -5)], "Arcane Luck I");
    assert_eq!(find(&pins[1]), [(5, -1)], "Moonlit Fortune II");
    assert_eq!(find(&pins[2]), [(-3, -5)], "Heaven");
    assert!(find(&pin("Something Else", 123.0)).is_empty());
}

fn pin(name: &str, price: f64) -> Pin {
    let money = Requirement {
        name: "Money".into(),
        ready: true,
        amount: Some((13e6, price)),
    };
    Pin {
        name: name.into(),
        header: Some((1, 1)),
        requirements: vec![money],
    }
}

/// Clicking the Heaven pin opened the tree with Heaven in the middle.
#[test]
fn checks_the_upgrade_in_the_middle_of_the_tree() {
    let ocr = Ocr::new().unwrap();
    for scale in SIZES {
        let frame = scale(&load("tree_centered"));
        assert_eq!(detect(&frame), Screen::UpgradeTree);
        assert_eq!(tree::centered(&frame), Some(NodeState::Available));
        let is_centered =
            |name, price| tree::centered_pin(&ocr, &frame, &pin(name, price)).unwrap();
        assert!(is_centered("Heaven", 1.0), "by name");
        assert!(is_centered("Unreadable", 50_000.0), "by price");
        assert!(!is_centered("Arcane Rate I", 104_500.0));
        assert!(check_point(&frame, Screen::UpgradeTree, tree::CENTER).is_ok());

        // Opened with the Upgrade button: the owned Start node is in the middle.
        let start = scale(&load("tree"));
        assert_eq!(tree::centered(&start), Some(NodeState::Owned));
        assert!(!tree::centered_pin(&ocr, &start, &pin("Start", 1.0)).unwrap());
    }
}

/// The first real attempt: the game had zoomed in much further than in older pictures, and
/// an affordable upgrade has a green outline.
#[test]
fn checks_an_affordable_upgrade_when_zoomed_in() {
    let ocr = Ocr::new().unwrap();
    let frame = load("live_tree_affordable");
    let is_centered = |name, price| tree::centered_pin(&ocr, &frame, &pin(name, price)).unwrap();
    assert_eq!(tree::centered(&frame), Some(NodeState::Available));
    assert!(is_centered("Heaven", 1.0), "by name");
    assert!(is_centered("Unreadable", 50_000.0), "by price");
    assert!(!is_centered("Arcane Rate I", 104_500.0));
    assert!(check_point(&frame, Screen::UpgradeTree, tree::CENTER).is_ok());
}

/// Captured by the macro itself, opened on Start. Moving the picture puts another upgrade in
/// the middle, like the game does when its pin is clicked.
#[test]
fn checks_the_upgrade_in_fullscreen() {
    let ocr = Ocr::new().unwrap();
    let start = load("tree_fullscreen");
    assert_eq!(detect(&start), Screen::UpgradeTree);
    assert!(check_click(&start, Button::TreeExit).is_ok());
    assert_eq!(tree::centered(&start), Some(NodeState::Owned));
    assert!(!tree::centered_pin(&ocr, &start, &pin("Start", 1.0)).unwrap());

    let opened_on = |x: i64, y: i64| {
        let mut image = image::RgbImage::from_pixel(2560, 1440, image::Rgb([20, 20, 27]));
        replace(&mut image, &start.image, 1280 - x, 725 - y);
        let buttons = crop_imm(&start.image, 850, 1200, 860, 240).to_image();
        replace(&mut image, &buttons, 850, 1200);
        Frame::new(image)
    };
    let frame = opened_on(1855, 658);
    let is_centered = |name, price| tree::centered_pin(&ocr, &frame, &pin(name, price)).unwrap();
    assert_eq!(detect(&frame), Screen::UpgradeTree);
    assert_eq!(tree::centered(&frame), Some(NodeState::Available));
    // Its long name is too small to read every time, but the price is enough.
    assert!(is_centered("Moonlit Fortune II", 390_000.0));
    assert!(is_centered("Unreadable", 390_000.0), "by price");
    assert!(!is_centered("Arcane Rate I", 104_500.0));
    assert!(check_point(&frame, Screen::UpgradeTree, tree::CENTER).is_ok());

    // This one is not pinned, so it must not be bought.
    let frame = opened_on(2201, 326);
    assert_eq!(tree::centered(&frame), Some(NodeState::Available));
    assert!(!tree::centered_pin(&ocr, &frame, &pin("Arcane Rate II", 192_500.0)).unwrap());
}

/// The see-through arrow button is gray in front of a bright sky.
#[test]
fn reads_pins_in_front_of_a_bright_sky() {
    let pins = hud::pins(&Ocr::new().unwrap(), &load("live_pins_bright_sky")).unwrap();
    let found: Vec<_> = pins.iter().map(|p| (&*p.name, p.can_buy())).collect();
    assert_eq!(
        found,
        [
            ("Heaven", true),
            ("Arcane Rate I", false),
            ("Moonlit Fortune II", false),
        ]
    );
    assert!(pins.iter().all(|p| p.consistent()), "{pins:#?}");
}

#[test]
fn reads_pins_in_fullscreen() {
    let frame = load("live_pins_fullscreen");
    // The dark world is black at the bottom, which must not look like a cutscene.
    assert_eq!(detect(&frame), Screen::World);
    let pins = hud::pins(&Ocr::new().unwrap(), &frame).unwrap();
    let names: Vec<_> = pins.iter().map(|p| &*p.name).collect();
    assert_eq!(names, ["Golden", "Arcane Luck II", "Omega Spawn"]);
    let counts: Vec<_> = pins.iter().map(|p| p.header).collect();
    assert_eq!(counts, [Some((4, 5)), Some((5, 6)), Some((3, 5))]);
    assert!(pins.iter().all(|p| p.consistent()), "{pins:#?}");
}

/// The main view of a 2560x1372 window, laid out for a window of another size. The game
/// moves its panels there and resizes them, but never stretches them.
fn main_view_in(frame: &Frame, (w, h): (u32, u32), pins: f32) -> Frame {
    let mut image = image::RgbImage::from_pixel(w, h, image::Rgb([60; 3]));
    let (width, height) = (w as f32, h as f32);
    // Copies an area, so that a point of it lands on the same point of the new window.
    let mut place = |[l, t, r, b]: [u32; 4], from: (f32, f32), to: (f32, f32), scale: f32| {
        let part = crop_imm(&frame.image, l, t, r - l, b - t).to_image();
        let size = |length: u32| (length as f32 * scale).round() as u32;
        let part = resize(&part, size(r - l), size(b - t), FilterType::CatmullRom);
        let at = |side: u32, from: f32, to: f32| (to + (side as f32 - from) * scale) as i64;
        replace(&mut image, &part, at(l, from.0, to.0), at(t, from.1, to.1));
    };
    let menu = width / 2560.0 * (2560.0 / 1372.0 / (width / height).max(16.0 / 9.0)).sqrt();
    place([0, 448, 435, 896], (0.0, 686.0), (0.0, height / 2.0), menu);
    let right = (2560.0, 686.0);
    place([2150, 115, 2560, 1254], right, (width, height / 2.0), pins);
    let upgrade = (1280.0, 1265.0);
    let to = (width / 2.0, height * 0.922);
    let size = (width / 2560.0 + height / 1372.0) / 2.0;
    place([1203, 1190, 1356, 1361], upgrade, to, size);
    Frame::new(image)
}

fn check_pins_in(windows: &[(u32, u32)]) {
    let ocr = Ocr::new().unwrap();
    let source = load("live_pins_bright_sky");
    for &window in windows {
        let usual = (window.1 as f32 / 1372.0).sqrt();
        // The space next to the panel and the settings of the game change its size a little.
        for pins in [usual, usual * 1.12] {
            let frame = main_view_in(&source, window, pins);
            assert_eq!(detect(&frame), Screen::World, "{window:?}");
            let found = hud::located_pins(&ocr, &frame).unwrap();
            let names: Vec<_> = found.iter().map(|(p, _)| (&*p.name, p.can_buy())).collect();
            let expected = [
                ("Heaven", true),
                ("Arcane Rate I", false),
                ("Moonlit Fortune II", false),
            ];
            assert_eq!(names, expected, "{window:?} at {pins}");
            assert!(found.iter().all(|(p, _)| p.consistent()), "{found:#?}");

            // The title of the first pin is at (2320, 247) in the original picture.
            let (x, y) = frame.to_pixels(found[0].1);
            let title_x = window.0 as f32 - (2560.0 - 2320.0) * pins;
            let title_y = window.1 as f32 / 2.0 - (686.0 - 247.0) * pins;
            assert!((x as f32 - title_x).abs() < 40.0, "{window:?}: {x}");
            assert!((y as f32 - title_y).abs() < 6.0, "{window:?}: {y}");
        }
        let frame = main_view_in(&source, window, usual);
        let wallet = hud::wallet(&ocr, &frame).unwrap();
        assert_eq!(wallet, (Some(13_714_000.0), Some(153_139.0)), "{window:?}");
    }
}

#[test]
fn reads_pins_with_a_hidden_taskbar() {
    check_pins_in(&[(1920, 1057), (2560, 1417)]);
}

#[test]
fn reads_pins_in_other_fullscreen_sizes() {
    check_pins_in(&[(1920, 1080), (3840, 2160)]);
}

#[test]
fn reads_pins_in_windows_of_another_shape() {
    check_pins_in(&[(1920, 1017), (1920, 1200), (3440, 1440)]);
}

/// Captured by the macro itself, with Roblox on one half of the screen.
#[test]
fn reads_the_main_view_on_half_a_screen() {
    let ocr = Ocr::new().unwrap();
    let frame = load("live_pins_hidden_half_screen");
    assert_eq!(detect(&frame), Screen::World);
    let wallet = hud::wallet(&ocr, &frame).unwrap();
    assert_eq!(wallet, (Some(24_623_000.0), Some(188_930.0)));
    let PinsPanel::Closed(arrow) = hud::pins_panel(&frame) else {
        panic!("the pins are tucked away");
    };
    let (x, y) = frame.to_pixels(arrow);
    assert!((x - 1245).abs() < 4 && (y - 254).abs() < 4, "{x}, {y}");
}

/// "Money" on the dark player list looks a bit like the arrow. The real one is half covered.
#[test]
fn letters_are_not_the_pins_arrow() {
    let frame = load("leaderboard_mock");
    if let PinsPanel::Closed(p) | PinsPanel::Open(p) = hud::pins_panel(&frame) {
        assert!((p.x - 1978.0).abs() < 4.0 && p.y > 175.0, "{p:?}");
    }
}

#[test]
fn finds_the_pins_arrow() {
    for scale in SIZES {
        let PinsPanel::Open(p) = hud::pins_panel(&scale(&load("world"))) else {
            panic!("the pins are showing");
        };
        assert!(
            (p.x - 1708.0).abs() < 3.0 && (p.y - 186.0).abs() < 4.0,
            "{p:?}"
        );

        let hidden = scale(&load("pins_hidden"));
        let PinsPanel::Closed(p) = hud::pins_panel(&hidden) else {
            panic!("the pins are tucked away");
        };
        assert!(
            (p.x - 1979.0).abs() < 3.0 && (p.y - 184.0).abs() < 4.0,
            "{p:?}"
        );
        assert!(hud::pins(&Ocr::new().unwrap(), &hidden).unwrap().is_empty());
        assert!(check_point(&hidden, Screen::World, p).is_ok());
    }
    // Captured by the macro itself, where the button sat a little further from the edge.
    for name in ["live_pins_hidden", "live_pins_hidden_fog"] {
        let PinsPanel::Closed(p) = hud::pins_panel(&load(name)) else {
            panic!("missed the arrow in {name}");
        };
        assert!(
            (p.x - 1975.0).abs() < 5.0 && (p.y - 189.0).abs() < 4.0,
            "{p:?}"
        );
    }
    for name in ["tree", "crate_shop", "live_leaving_tree"] {
        assert_eq!(hud::pins_panel(&load(name)), PinsPanel::Missing, "{name}");
    }
}

/// A milestone is pinned below the upgrades, with a red bar and "451 / 10M".
#[test]
fn keeps_other_pins_out_of_the_upgrades() {
    let frame = load("live_pins_milestone");
    let pins = hud::pins(&Ocr::new().unwrap(), &frame).unwrap();
    let found: Vec<_> = pins.iter().map(|p| (p.name.as_str(), p.header)).collect();
    assert_eq!(
        found,
        [
            ("Heaven", Some((4, 5))),
            ("Arcane Rate I", Some((4, 6))),
            ("Moonlit Fortune II", Some((5, 9))),
        ]
    );
    for pin in &pins {
        assert!(pin.consistent(), "{pin:#?}");
    }
}

/// Heaven has everything, so its "Upgrade x / y ready" line changed to "Ready to buy!".
#[test]
fn recognizes_a_pin_that_is_ready_to_buy() {
    let ocr = Ocr::new().unwrap();
    let frame = load("live_pins_ready");
    let pins = hud::located_pins(&ocr, &frame).unwrap();
    let found: Vec<_> = pins.iter().map(|(p, _)| (&*p.name, p.can_buy())).collect();
    assert_eq!(
        found,
        [
            ("Heaven", true),
            ("Arcane Rate I", false),
            ("Moonlit Fortune II", false),
        ]
    );
    assert_eq!(pins[0].0.header, Some((5, 5)));
    assert!(pins.iter().all(|(p, _)| p.consistent()));
    assert!(check_point(&frame, Screen::World, pins[0].1).is_ok());

    let goals = pins.iter().rev().map(|(p, _)| Goal {
        name: p.name.clone(),
        enabled: true,
        ..Goal::default()
    });
    let pins: Vec<_> = pins.iter().map(|(p, _)| p.clone()).collect();
    let choice = choose_upgrade(&goals.collect::<Vec<_>>(), &pins);
    assert_eq!(choice, Choice::Buy(0), "even with the lowest priority");
}

/// With fewer pins the panel is shorter, so its arrow sits lower.
#[test]
fn finds_the_pins_arrow_at_other_heights() {
    for (name, x) in [("world", 1690), ("pins_hidden", 1955)] {
        let mut frame = load(name);
        let button = crop_imm(&frame.image, x, 164, 40, 42).to_image();
        let above = crop_imm(&frame.image, x, 120, 40, 42).to_image();
        replace(&mut frame.image, &above, x as i64, 164);
        assert_eq!(hud::pins_panel(&frame), PinsPanel::Missing);
        replace(&mut frame.image, &button, x as i64, 414);
        let (PinsPanel::Open(p) | PinsPanel::Closed(p)) = hud::pins_panel(&frame) else {
            panic!("lost the arrow in {name}");
        };
        assert!((p.y - 434.0).abs() < 5.0, "{p:?}");
    }
}

/// The picture is a mock: the real game with a player list drawn on top.
#[test]
fn notices_the_leaderboard() {
    let ocr = Ocr::new().unwrap();
    assert!(hud::leaderboard_open(&ocr, &load("leaderboard_mock")).unwrap());
    for name in ["world", "pins_hidden"] {
        assert!(!hud::leaderboard_open(&ocr, &load(name)).unwrap(), "{name}");
    }
}

#[test]
fn points_at_pin_titles() {
    let pins = hud::located_pins(&Ocr::new().unwrap(), &load("world")).unwrap();
    let heights: Vec<_> = pins.iter().map(|(_, p)| p.y).collect();
    assert!((heights[0] - 234.0).abs() < 6.0, "{heights:?}");
    assert!(heights.is_sorted());
}

/// The panel is from the user's picture, placed where the shop centers it.
#[test]
fn leaves_queued_crates_alone() {
    let ocr = Ocr::new().unwrap();
    for scale in SHOP_SIZES {
        let frame = scale(&load("crate_queued"));
        assert_eq!(detect(&frame), Screen::CrateShop);
        let expected = CratePage::Opening {
            name: "Common Crate".into(),
            seconds_left: Some(58),
        };
        assert_eq!(hud::crate_page(&ocr, &frame).unwrap(), expected);
        assert!(check_click(&frame, Button::CrateClaim).is_err());
        assert!(check_click(&frame, Button::CrateBuy).is_err());
    }
}

/// From a friend's computer, where the macro did not recognize the shop at all.
#[test]
fn recognizes_the_shop_in_a_1080p_window() {
    let ocr = Ocr::new().unwrap();
    let frame = load("crate_opening_1080p");
    assert_eq!(detect(&frame), Screen::CrateShop);
    let expected = CratePage::Opening {
        name: "Rare Crate".into(),
        seconds_left: Some(354),
    };
    assert_eq!(hud::crate_page(&ocr, &frame).unwrap(), expected);
    assert_eq!(hud::page_number(&ocr, &frame).unwrap(), Some((1, 6)));
    assert_eq!(hud::restock_seconds(&ocr, &frame).unwrap(), Some(23));
    assert_eq!(hud::shop_gems(&ocr, &frame).unwrap(), Some(805.0));
    for button in [Button::CrateNext, Button::CratePrev, Button::CrateClose] {
        assert!(check_click(&frame, button).is_ok(), "{button:?}");
    }
    // Skip, Luck Boosts and "Now 32", all for Robux.
    for (x, y) in [
        (1759, 525),
        (1759, 575),
        (1759, 660),
        (1759, 711),
        (437, 215),
    ] {
        // From pixels back to the coordinates of the shop.
        let below_bar = (y - 58) as f32 / (1017 - 58) as f32;
        let p = shop_pt(x as f32 / 0.96, 45.3 + below_bar * (1064.0 - 45.3));
        assert!(check_point(&frame, Screen::CrateShop, p).is_err());
    }
    assert!(check_click(&frame, Button::CrateBuy).is_err());
    assert!(check_click(&frame, Button::CrateClaim).is_err());
}

/// Captured by the macro itself. The panels are larger here than in a window.
#[test]
fn recognizes_the_shop_in_fullscreen() {
    let ocr = Ocr::new().unwrap();
    let frame = load("crate_shop_fullscreen");
    assert_eq!(detect(&frame), Screen::CrateShop);
    let expected = CratePage::Offer(CrateOffer {
        name: "Uncommon Crate".into(),
        open_seconds: Some(300),
        price: Some(750.0),
        buyable: true,
        page: Some((3, 6)),
        restock_seconds: Some(433),
        gems: Some(168_930.0),
    });
    assert_eq!(hud::crate_page(&ocr, &frame).unwrap(), expected);
    for button in [
        Button::CrateBuy,
        Button::CrateNext,
        Button::CratePrev,
        Button::CrateClose,
    ] {
        assert!(check_click(&frame, button).is_ok(), "{button:?}");
    }
    assert!(check_click(&frame, Button::CrateClaim).is_err());
    // The ends of the Robux price and of "Now 32", which is green instead of pink.
    for (x, y) in [
        (1909, 1022),
        (2429, 1022),
        (2168, 978),
        (2168, 1067),
        (506, 295),
        (718, 295),
        (612, 265),
        (612, 325),
    ] {
        // From pixels back to the coordinates of the shop.
        let below_bar = (y - 58) as f32 / (1440 - 58) as f32;
        let p = shop_pt(x as f32 / 1.28, 45.3 + below_bar * (1064.0 - 45.3));
        let zones = robux_zones(Screen::CrateShop);
        assert!(zones.iter().any(|z| z.contains(p)), "{x}, {y}");
    }
}

/// From the first real run: the panels were still sliding in on page 2.
#[test]
fn stays_in_the_shop_while_panels_slide() {
    let ocr = Ocr::new().unwrap();
    let frame = load("crate_sliding");
    assert_eq!(detect(&frame), Screen::CrateShop);
    assert_eq!(hud::page_number(&ocr, &frame).unwrap(), Some((2, 6)));
    assert_eq!(hud::crate_page(&ocr, &frame).unwrap(), CratePage::NotReady);
    assert!(check_click(&frame, Button::CrateNext).is_ok());
    // Not at rest, so buying must wait.
    assert!(check_click(&frame, Button::CrateBuy).is_err());
}

#[test]
fn recognizes_locked_crates() {
    let ocr = Ocr::new().unwrap();
    for frame in SHOP_SIZES.map(|scale| scale(&load("crate_locked"))) {
        assert_eq!(detect(&frame), Screen::CrateShop);
        assert_eq!(hud::page_number(&ocr, &frame).unwrap(), Some((5, 6)));
        assert_eq!(hud::crate_page(&ocr, &frame).unwrap(), CratePage::Locked);
        assert!(check_click(&frame, Button::CrateNext).is_ok());
        assert!(check_click(&frame, Button::CrateBuy).is_err());
    }
    let normal = hud::crate_page(&ocr, &load("crate_shop")).unwrap();
    assert!(matches!(normal, CratePage::Offer(_)));
}

#[test]
fn tells_ready_opening_and_buyable_crates_apart() {
    let ocr = Ocr::new().unwrap();
    let common = || "Common Crate".to_string();
    for scale in SHOP_SIZES {
        let ready = scale(&load("crate_ready"));
        let expected = CratePage::Ready { name: common() };
        assert_eq!(hud::crate_page(&ocr, &ready).unwrap(), expected);
        assert_eq!(hud::shop_gems(&ocr, &ready).unwrap(), Some(154_889.0));
        assert!(check_click(&ready, Button::CrateClaim).is_ok());

        let opening = scale(&load("crate_opening"));
        let expected = CratePage::Opening {
            name: common(),
            seconds_left: Some(29),
        };
        assert_eq!(hud::crate_page(&ocr, &opening).unwrap(), expected);
        assert_eq!(hud::restock_seconds(&ocr, &opening).unwrap(), Some(56));
        // The gem counter has moved left here, next to a red "-250".
        assert_eq!(hud::shop_gems(&ocr, &opening).unwrap(), Some(154_639.0));
        assert!(check_click(&opening, Button::CrateClaim).is_err());
        assert!(check_click(&opening, Button::CrateBuy).is_err());

        let expected = CratePage::Offer(CrateOffer {
            name: "Uncommon Crate".into(),
            open_seconds: Some(300),
            price: Some(750.0),
            buyable: true,
            page: Some((4, 6)),
            restock_seconds: Some(44),
            gems: Some(154_639.0),
        });
        let offer = scale(&load("crate_shop_page4"));
        assert_eq!(hud::crate_page(&ocr, &offer).unwrap(), expected);
        assert!(check_click(&offer, Button::CrateClaim).is_err());
        assert!(check_click(&offer, Button::CrateBuy).is_ok());
    }
}

/// Skip and Luck Boost cost Robux, but are green or blue like harmless buttons.
#[test]
fn never_clicks_skips_or_luck_boosts() {
    let ready = load("crate_ready");
    for p in [shop_pt(1836.0, 722.0), shop_pt(1836.0, 775.0)] {
        assert!(check_point(&ready, Screen::CrateShop, p).is_err());
    }
    let opening = load("crate_opening");
    for p in [
        shop_pt(1836.0, 551.0),
        shop_pt(1836.0, 604.0),
        shop_pt(1836.0, 694.0),
        shop_pt(1836.0, 747.0),
    ] {
        assert!(check_point(&opening, Screen::CrateShop, p).is_err());
    }
}

#[test]
fn reads_gems_wherever_the_counter_moves() {
    let ocr = Ocr::new().unwrap();
    for (name, gems) in [
        ("crate_shop", 150_320.0),
        ("crate_ready", 154_889.0),
        ("crate_opening", 154_639.0),
        ("crate_shop_page4", 154_639.0),
        ("crate_locked", 155_139.0),
        ("crate_sliding", 156_889.0),
    ] {
        let read = hud::shop_gems(&ocr, &load(name)).unwrap();
        assert_eq!(read, Some(gems), "{name}");
    }
}

fn camper() -> Worker {
    Worker {
        name: "Camper".into(),
        tier: Some("Rare".into()),
        chance: 6,
    }
}

#[test]
fn reads_the_text_of_cutscenes() {
    let ocr = Ocr::new().unwrap();
    for (name, block, rarity) in [
        ("cutscene_text", "Voidrinyx", 6_666_666),
        ("cutscene_text_no_bars", "Chromatic Amorphalus", 125_000_000),
    ] {
        for scale in SIZES {
            let expected = Banner {
                block: Some(block.into()),
                rarity: Some(rarity),
            };
            let read = banner::banner(&ocr, &scale(&load(name))).unwrap();
            assert_eq!(read, Some(expected), "{name}");
        }
    }
}

#[test]
fn reads_the_worker_from_a_crate() {
    let ocr = Ocr::new().unwrap();
    for scale in SIZES {
        let read = banner::worker(&ocr, &scale(&load("crate_worker"))).unwrap();
        assert_eq!(read, Some(camper()));
    }
}

/// Paints everything around the letters in one color, like a scene in a bright world.
fn on_background(name: &str, color: [u8; 3], rows: std::ops::Range<u32>) -> Frame {
    let mut frame = load(name);
    let image = frame.image.clone();
    for y in rows {
        for x in 8..image.width() - 8 {
            // The outline is about 6 pixels wide.
            let near = crop_imm(&image, x - 6, y - 6, 13, 13).to_image();
            if !near.pixels().any(|p| p.0.iter().max() > Some(&170)) {
                frame.image.put_pixel(x, y, image::Rgb(color));
            }
        }
    }
    frame
}

#[test]
fn reads_big_letters_in_bright_worlds() {
    let ocr = Ocr::new().unwrap();
    for color in [[150, 210, 255], [240, 240, 235], [90, 200, 80]] {
        let frame = on_background("cutscene_text", color, 890..1015);
        let read = banner::banner(&ocr, &frame).unwrap().unwrap();
        assert_eq!(read.rarity, Some(6_666_666), "{color:?}");
        let frame = on_background("crate_worker", color, 850..1030);
        let read = banner::worker(&ocr, &frame).unwrap();
        assert_eq!(read, Some(camper()), "{color:?}");
    }
}

#[test]
fn finds_no_big_letters_on_other_screens() {
    let ocr = Ocr::new().unwrap();
    for file in std::fs::read_dir("tests/fixtures").unwrap() {
        let path = file.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap().to_string();
        let frame = Frame::open(&path).unwrap();
        if !name.starts_with("cutscene_text") {
            assert_eq!(banner::banner(&ocr, &frame).unwrap(), None, "{name}");
        }
        if name != "crate_worker" {
            assert_eq!(banner::worker(&ocr, &frame).unwrap(), None, "{name}");
        }
    }
}

#[test]
fn reads_the_biome_on_a_loading_screen() {
    let ocr = Ocr::new().unwrap();
    for name in ["loading", "live_loading"] {
        for resize in SIZES {
            let biome = banner::biome(&ocr, &resize(&load(name))).unwrap();
            assert_eq!(biome.as_deref(), Some("Overworld"), "{name}");
        }
    }
}

#[test]
fn reports_each_loading_screen_once() {
    let mut names = vec!["world"];
    names.extend(["loading"; 4]);
    names.extend(["world"; 5]);
    // This one shows too shortly to read it twice.
    names.push("live_loading");
    names.extend(["world"; 5]);
    let seen = watch(&Claims::default(), &names);
    let name = "Overworld".to_string();
    let overworld = Event::Biome { name };
    for (i, events) in seen.iter().enumerate() {
        match i {
            2 | 14 => assert_eq!(&events[..], std::slice::from_ref(&overworld), "{i}"),
            _ => assert_eq!(events[..], [], "{i}"),
        }
    }
}

/// What the watcher reports for each of these pictures, one second apart.
fn watch(claims: &Claims, names: &[&str]) -> Vec<Vec<Event>> {
    watch_with(claims, Some(Ocr::new().unwrap()), names)
}

fn watch_with(claims: &Claims, ocr: Option<Ocr>, names: &[&str]) -> Vec<Vec<Event>> {
    let mut watcher = Watcher::new(claims, ocr);
    let start = Instant::now();
    let see = |(i, name): (usize, &&str)| {
        let now = start + Duration::from_secs(i as u64);
        watcher.see(load(name), now).unwrap()
    };
    names.iter().enumerate().map(see).collect()
}

#[test]
fn reports_a_cutscene_once() {
    let mut names = vec!["world", "cutscene", "cutscene"];
    names.extend(["cutscene_text"; 5]);
    names.extend(["world"; 9]);
    let seen = watch(&Claims::default(), &names);
    let reported: Vec<_> = (0..seen.len()).filter(|&i| !seen[i].is_empty()).collect();
    assert_eq!(reported, [4], "after reading the same text twice");
    let [
        Event::Cutscene {
            block,
            rarity,
            picture,
        },
    ] = &seen[4][..]
    else {
        panic!("{:?}", seen[4]);
    };
    assert_eq!(block.as_deref(), Some("Voidrinyx"));
    assert_eq!(*rarity, Some(6_666_666));
    assert!(picture.is_some());
}

#[test]
fn reports_a_cutscene_whose_text_shows_only_once() {
    let names = [
        "cutscene",
        "cutscene_text",
        "cutscene",
        "cutscene",
        "cutscene",
        "cutscene",
    ];
    let events: Vec<_> = watch(&Claims::default(), &names).concat();
    assert!(
        matches!(
            &events[..],
            [Event::Cutscene {
                rarity: Some(6_666_666),
                picture: Some(_),
                ..
            }]
        ),
        "{events:?}"
    );
}

#[test]
fn reports_a_cutscene_without_text_when_it_is_over() {
    let mut names = vec!["cutscene"; 3];
    names.extend(["world"; 9]);
    let events: Vec<_> = watch(&Claims::default(), &names).concat();
    let nothing_read = Event::Cutscene {
        block: None,
        rarity: None,
        picture: None,
    };
    assert_eq!(events, [nothing_read]);
    // The text alone could be someone else's, so it takes the black bars.
    let events = watch(&Claims::default(), &["cutscene_text_no_bars"; 3]).concat();
    assert_eq!(events, []);
}

/// Then nothing can be read, but the black bars still show that there is a cutscene.
#[test]
fn reports_a_cutscene_without_the_language_pack() {
    let mut names = vec!["world"; 2];
    names.extend(["cutscene_text"; 3]);
    names.extend(["world"; 9]);
    let events = watch_with(&Claims::default(), None, &names).concat();
    let [
        Event::Cutscene {
            block: None,
            rarity: None,
            picture: Some(_),
        },
    ] = &events[..]
    else {
        panic!("{events:?}");
    };
}

#[test]
fn reports_what_came_out_of_a_crate() {
    let claims = Claims::default();
    claims.begin("Rare Crate");
    let names = [
        "crate_ready",
        "world",
        "crate_worker",
        "crate_worker",
        "crate_worker",
    ];
    let events = watch(&claims, &names).concat();
    let [
        Event::Unboxed {
            crate_name,
            worker,
            picture: Some(_),
        },
    ] = &events[..]
    else {
        panic!("{events:?}");
    };
    assert_eq!(
        (crate_name.as_str(), worker),
        ("Rare Crate", &Some(camper()))
    );

    // One look at it is enough if there are no more.
    claims.begin("Rare Crate");
    let mut watcher = Watcher::new(&claims, Some(Ocr::new().unwrap()));
    assert_eq!(
        watcher.see(load("crate_worker"), Instant::now()).unwrap(),
        []
    );
    claims.finish();
    let events = watcher.see(load("crate_shop"), Instant::now()).unwrap();
    assert!(
        matches!(
            &events[..],
            [Event::Unboxed {
                worker: Some(_),
                ..
            }]
        ),
        "{events:?}"
    );

    // Without a claim, the same picture means nothing.
    assert_eq!(watch(&claims, &["crate_worker"; 3]).concat(), []);
    claims.begin("Rare Crate");
    claims.cancel();
    assert_eq!(watch(&claims, &["crate_worker"; 3]).concat(), []);
}
