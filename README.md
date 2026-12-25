# Rust Mayhem

A Windows macro for the Roblox game Block Mayhem. It buys your pinned upgrades, visits the crate shop at every restock, and tells you on Discord what it did.

> [!WARNING]
> **Change these settings in Block Mayhem first.** Open them at the top left, next to the Roblox icon.
>
> - **Interface:** set **HUD Scale** to **75%**. The macro needs this to find the buttons.
> - **World:** turning off other players is recommended.
>
> The macro adapts to the size of the Roblox window, with or without the taskbar. It has been used most on a 2K screen (2560 × 1440) with 75% HUD Scale.

![The control panel](docs/panel.png)

It only looks at the Roblox window and uses the mouse and keyboard, like a player would. It does not read or change the game's memory.

## What it does

- **Upgrades:** buys the upgrades you pinned in the game, in the order you choose.
- **Crates:** walks to the shop, buys the crates you picked, opens them and claims the workers. You decide how many gems to keep. The list shows how many of each the shop had at the last visit.
- **In between:** holds the space bar while there is nothing to do, and leaves you alone for 15 seconds after you click or scroll.
- **Never spends Robux:** crates that cost Robux are locked in the list, and it checks for Robux buttons before it clicks to buy.
- **Stats:** remembers the last 20 sessions: runtime, purchases, biomes, and the last 10 cutscenes. Click a number on the left of the app to see what is behind it.
- **Discord:** sends purchases, the crates in stock, problems, and screenshots of unboxings and cutscenes. It can ping you for rare blocks.
- **Private server:** opens Roblox in your private server if it is not open, or if it closes while the macro runs. If the macro gets stuck, it closes Roblox and opens it again. Only if you add a link.

## Install

You need Windows 10 or 11 and the Roblox app.

1. Download `Rust Mayhem.exe` from the Releases page.
2. Put it in a folder of its own. It saves its settings and stats next to itself.
3. Start it. Windows may warn you because the program is not signed. If you trust it, choose **More info**, then **Run anyway**.

After that, the app updates itself. It looks for a new version on GitHub when it starts, asks you, and replaces its own file. Your settings and stats stay. For pre-releases there is only a small note next to the version.

If the window does not open, install Microsoft's [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). Most computers already have it.

## Use

1. Open Block Mayhem, set HUD Scale to 75% (see the top of this page), pin the upgrades you want, and close the game's menus.
2. Press **Scan pins** and drag the list into the order you want to buy.
3. Switch on the crates you want and set how many gems to keep.
4. Press **Start**.

| Key | What it does |
|---|---|
| <kbd>F1</kbd> | Start |
| <kbd>F2</kbd> | Pause or continue |
| <kbd>F3</kbd> | Stop, in any window |

Keep Roblox in front while it runs. The macro stops if you switch to another window.

## Discord

1. In Discord, open the channel's settings, then **Integrations**, then **Webhooks**, and create a webhook.
2. Paste its link into the **Discord** tab of the app and switch Discord on.
3. Press **Test message** to see if it works.

For a single crate or upgrade, press **Alerts** next to **Crates** or **Upgrades** in the **Setup** tab. For each crate you can choose what happens when the shop sells it and when the macro buys it, and for each upgrade what happens when the macro buys it: nothing, a message or a ping for you. Only Pandora's Crate can also ping @everyone. Each of these messages has a screenshot, and a crate in stock is only reported once per restock.

To get pinged for rare blocks, add your Discord user ID and a rarity: at least 1 in 1M for yourself and 1 in 100M for @everyone. For your ID, turn on Developer Mode in Discord's advanced settings, then right-click your name and copy it.

**Never share `config.json`.** It contains your webhook link, and anyone who has that can post in your channel. It also contains the link to your private server, if you added one. To give the macro to a friend, send only the `.exe`.

## Private server

1. On the page of Block Mayhem on roblox.com, go to **Servers**, open the menu of your private server and choose **Configure**. Copy its link.
2. Paste it into the **Private server** tab of the app.
3. Press **Open it now** to see if it works.

If Roblox is not open when you press **Start**, or closes while the macro runs, the macro opens it in that server and goes on once the game has loaded. If the macro gets stuck, for example because a menu it does not know stays open or a loading screen does not end within three minutes, it closes Roblox, opens it in that server again and starts over instead of stopping. It opens Roblox up to five times an hour, and stops after that. To close Roblox yourself, stop the macro first.

Switching to another window while the macro walks or clicks still stops it, and leaves Roblox open. Without a link, the macro never opens or closes Roblox, and stops when it gets stuck.

## If something does not work

- **"Windows is missing the English language pack":** press **Install** in the app and allow it when Windows asks. The macro uses the pack to read the game's text. Until it is there, the macro only holds space and reports cutscenes without their names. If you close the app during the installation, a terminal shows the rest. You can also install it yourself, in a PowerShell that runs as administrator:

  ```powershell
  Add-WindowsCapability -Online -Name "Language.OCR~~~en-US~0.0.1.0"
  ```

- **Something went wrong:** the macro saves a picture of the game in the `debug` folder next to it. It keeps the latest 10 and deletes older ones.
- **It misses the crate shop:** record your own walk. You need the source code for that, see below.
- **It clicks in the wrong places:** check that HUD Scale is at 75%. If it is, the crate shop may not fit your window size: try a maximized window with the taskbar showing.

## Build it yourself

You need [Rust](https://rustup.rs) with the Visual Studio C++ build tools.

```powershell
# Run it while working on it
cargo run -p mayhem-app

# Run the tests
cargo test

# Record your own walk to the crate shop: walk there, press E, then F9
cargo run -- record crates
```

To make the `.exe` for sharing, run this in PowerShell 7. The result is `dist\Rust Mayhem.exe`.

```powershell
pwsh -ExecutionPolicy Bypass -File release.ps1
```

### Release a new version

1. Change `version` at the top of `Cargo.toml`. That is the only place.
2. Run `release.ps1`.
3. Make a release on GitHub with the `.exe`, and begin its name with the same version: `v1.0.0` or `v1.0.0 - Public release`. The name of the tag does not matter.

The app offers a release as an update if its version is higher. If you mark it as a pre-release, the app shows a small note instead of a prompt. The description of the release is shown as what is new.

| Folder | What is in it |
|---|---|
| `src` | The macro: reading the screen, walking, clicking, Discord |
| `app` | The control panel, made with [Tauri](https://tauri.app) |
| `routes` | The recorded walk to the crate shop, which is built into the app |
| `tests` | Tests that run on screenshots of the game |
