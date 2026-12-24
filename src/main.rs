use anyhow::Result;
use clap::{Parser, Subcommand};
use rust_mayhem::frame::Frame;
use rust_mayhem::input::{Input, Interrupted, Stop};
use rust_mayhem::ocr::Ocr;
use rust_mayhem::route::{self, Route};
use rust_mayhem::screen::{self, Button, Screen};
use rust_mayhem::window::{self, GameWindow};
use rust_mayhem::{hud, tree};
use std::path::PathBuf;

/// Block Mayhem macro. Press F3 at any time to stop.
#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show what the macro sees. Never clicks or types.
    Status {
        /// Read a saved screenshot instead of the game
        #[arg(long)]
        image: Option<PathBuf>,
    },
    /// Save a picture of the game window
    Snapshot { file: PathBuf },
    /// Click one button, if it is safe
    Click { button: Button },
    /// Reset the character (Esc, R, Enter)
    Reset {
        #[arg(long, default_value_t = 6000)]
        respawn_ms: u64,
    },
    /// Reset, then record your walk until F9
    Record {
        name: String,
        #[arg(long, default_value_t = 6000)]
        respawn_ms: u64,
    },
    /// Reset, then replay a recorded walk
    Play { name: String },
    /// Replay a walk to the crate shop several times and count how often it arrives
    Test {
        name: String,
        #[arg(long, default_value_t = 5)]
        times: u32,
    },
}

fn main() -> Result<()> {
    window::use_real_pixels();
    match Cli::parse().command {
        Command::Status { image: Some(file) } => status(&Frame::open(&file)?),
        Command::Status { image: None } => status(&GameWindow::find()?.capture()?),
        Command::Snapshot { file } => {
            GameWindow::find()?.capture()?.image.save(&file)?;
            println!("Saved {}", file.display());
            Ok(())
        }
        Command::Click { button } => with_input(|input| {
            input.click(button)?;
            input.wait(700)?;
            println!("Now on: {:?}", screen::detect(&input.window.capture()?));
            Ok(())
        }),
        Command::Reset { respawn_ms } => with_input(|input| input.reset_character(respawn_ms)),
        Command::Record { name, respawn_ms } => {
            let path = route::path(&name)?;
            with_input(|input| {
                let route = Route::record(input, respawn_ms)?;
                route.save(&path)?;
                println!("Saved {} steps to {}", route.steps.len(), path.display());
                Ok(())
            })
        }
        Command::Test { name, times } => {
            let route = Route::load(&route::path(&name)?)?;
            with_input(|input| test_route(input, &route, times))
        }
        Command::Play { name } => {
            let route = Route::load(&route::path(&name)?)?;
            with_input(|input| {
                route.play(input)?;
                input.wait(1000)?;
                println!("Now on: {:?}", screen::detect(&input.window.capture()?));
                Ok(())
            })
        }
    }
}

fn with_input(action: impl FnOnce(&mut Input) -> Result<()>) -> Result<()> {
    let window = GameWindow::find()?;
    let stop = Stop::listen();
    let on_ctrl_c = stop.clone();
    ctrlc::set_handler(move || on_ctrl_c.set())?;
    window.focus()?;
    action(&mut Input::new(&window, stop))
}

/// Returns whether the walk ended in the crate shop.
fn walk(input: &mut Input, route: &Route) -> Result<bool> {
    route.play(input)?;
    let arrived = input.wait_for(Screen::CrateShop, 4000).is_ok();
    input.check()?;
    Ok(arrived)
}

fn test_route(input: &mut Input, route: &Route, times: u32) -> Result<()> {
    std::fs::create_dir_all("debug")?;
    let mut arrived = 0;
    for i in 1..=times {
        let mut arrival = walk(input, route);
        while matches!(&arrival, Err(e) if e.is::<Interrupted>()) {
            println!("{i}/{times}: interrupted by the game, starting this walk again after it");
            input.wait_for_game()?;
            arrival = walk(input, route);
        }
        if arrival? {
            arrived += 1;
            println!("{i}/{times}: arrived");
            input.wait(500)?;
            input.click(Button::CrateClose)?;
            input.wait_for(Screen::World, 4000)?;
        } else {
            let file = format!("debug/missed-{i}.png");
            input.window.capture()?.image.save(&file)?;
            println!("{i}/{times}: missed, see {file}");
        }
    }
    println!("Arrived {arrived} of {times} times");
    Ok(())
}

fn status(frame: &Frame) -> Result<()> {
    let ocr = Ocr::new()?;
    let screen = screen::detect(frame);
    println!(
        "Screen: {screen:?} ({}x{})",
        frame.image.width(),
        frame.image.height()
    );
    match screen {
        Screen::World => {
            let (money, gems) = hud::wallet(&ocr, frame)?;
            println!("Money: {money:?}  Gems: {gems:?}");
            println!("Upgrade badge: {}", screen::upgrade_badge(frame));
            println!("Pins panel: {:?}", hud::pins_panel(frame));
            println!("Leaderboard: {}", hud::leaderboard_open(&ocr, frame)?);
            for pin in hud::pins(&ocr, frame)? {
                let verdict = match (pin.consistent(), pin.can_buy()) {
                    (false, _) => "UNSURE, will not act",
                    (true, true) => "READY TO BUY",
                    (true, false) => "not ready",
                };
                println!("{} - {verdict}", pin.name);
                for r in pin.requirements.iter().filter(|r| !r.ready) {
                    match r.amount {
                        Some((have, need)) => println!("  missing {}: {have}/{need}", r.name),
                        None => println!("  missing {}: amount unreadable", r.name),
                    }
                }
            }
        }
        Screen::UpgradeTree => {
            for node in tree::scan(frame) {
                println!("{:>3},{:>3}  {:?}", node.q, node.r, node.state);
            }
        }
        Screen::CrateShop => {
            println!("{:#?}", hud::crate_offer(&ocr, frame)?);
            println!("The macro sees: {:?}", hud::crate_page(&ocr, frame)?);
        }
        Screen::Loading => println!("A new world is loading."),
        Screen::Cutscene => println!("A cutscene is playing."),
        Screen::Unknown => println!("Not a screen I know, so the macro would not click."),
    }
    Ok(())
}
