// Pretends to be the Rust side, so the page can be opened in a normal browser while working on it:
//   python -m http.server 8123 --bind 127.0.0.1 --directory app/ui
//   http://127.0.0.1:8123/?state=running   (or crates, upgrades, idle, empty, error, crash, damaged,
//   missing, limited: without the language pack, limited is also running)
//   http://127.0.0.1:8123/overlay.html?state=running   (or crash, limited)
// Does nothing inside the real app.

if (location.hostname === "127.0.0.1" && !window.__TAURI__) {
  const state = new URLSearchParams(location.search).get("state") ?? "idle";
  const handlers = {};
  const send = (event, payload) => handlers[event]?.({ payload });
  const bot = (type, data) => send("bot", { type, data });

  const need = (name, have, needed) => ({ name, ready: have >= needed, amount: [have, needed] });
  const pins = [
    { name: "Moonrock Workers III", header: [3, 5], requirements: [need("Money", 9.22e6, 15e6), need("Moonrock", 113, 120), need("Nova", 40, 25), need("Wisp", 9, 5), need("Lunar", 80, 80)] },
    { name: "Faster Conveyor", header: [2, 2], requirements: [need("Money", 9.22e6, 4e6), need("Crystalline", 60, 60)] },
    { name: "Mutation Chance II", header: [1, 4], requirements: [need("Money", 9.22e6, 80e6), { name: "Amorphalus", ready: false, amount: null }, need("Glowshroom", 1372, 2500), need("Peace", 3, 1)] },
    { name: "<img src=x onerror=alert(1)>", header: null, requirements: [{ name: "<b>Borealis</b>", ready: false, amount: null }] },
  ];
  const offer = (name, price, open_seconds) => ({ name, price, open_seconds, buyable: true, page: [1, 4], restock_seconds: 526, gems: 152740 });
  const offers = [offer("Common Crate", 250, 30), offer("Uncommon Crate", 750, 300), offer("Mythical Crate", 1.2e6, 86400), offer("Nebula Crate", null, null)];
  const crates = ["Exclusive", "Pandora's", "Mythical", "Legendary", "Epic", "Rare", "Uncommon", "Common"].map((name) => `${name} Crate`);

  const empty = state === "empty";
  const config = {
    upgrades_enabled: true,
    goals: empty ? [] : [...pins.map((p) => ({ name: p.name, enabled: true })), { name: "Bigger Backpack", enabled: false }, { name: "Gem Luck IV", enabled: true }],
    crates_enabled: true,
    crates: crates.map((name) => ({ name, buy: name === "Rare Crate", in_stock: name === "Pandora's Crate" ? "me" : "off", bought: "off" })),
    gem_reserve: empty ? 0 : 12500,
    max_crates_per_visit: 5,
    crate_route: "crates",
    overlay: true,
    discord: {
      enabled: !empty,
      webhook: empty ? "" : "https://discord.com/api/webhooks/123456789012345678/not-a-real-one",
      starts: true, problems: true, upgrades: true, crates: false, unboxings: true, cutscenes: true, live_status: true,
      user_id: empty ? "" : "123456789012345678",
      ping_me_from: empty ? null : 1e6,
      ping_everyone_from: null,
    },
  };
  const missing = state === "missing" || state === "limited";
  let languagePack = { state: missing ? "missing" : "installed" };
  let running = false;
  let paused = false;

  const commands = {
    get_state() {
      if (state === "damaged") throw "config.json is damaged: expected `,` or `}` at line 9 column 5";
      return { config: structuredClone(config), running, paused, route_exists: !empty, robux_crates: ["Exclusive Crate"], language_pack: languagePack };
    },
    save_config: ({ config: changed }) => {
      Object.assign(config, structuredClone(changed));
    },
    // Works at the second try, so that a failure can be seen too.
    async install_language_pack() {
      const tell = (now) => send("language-pack", (languagePack = now));
      const wait = (ms) => new Promise((done) => setTimeout(done, ms));
      const first = languagePack.state === "missing";
      tell({ state: "asking" });
      await wait(800);
      if (first) return tell({ state: "failed", reason: "Windows did not get your permission" });
      for (let percent = 0; percent <= 100; percent += 5) {
        tell({ state: "installing", percent });
        await wait(300);
      }
      tell({ state: "installed" });
    },
    async scan_pins() {
      await new Promise((done) => setTimeout(done, 300));
      if (state === "error") throw "open the main view first (this is Menu)";
      for (const { name } of pins) {
        if (!config.goals.some((g) => g.name === name)) config.goals.push({ name, enabled: true });
      }
      return { pins, config: structuredClone(config) };
    },
    async test_discord() {
      await new Promise((done) => setTimeout(done, 300));
      if (state === "error") throw "Discord does not know this webhook, so the link is wrong or deleted";
      return "Sent, with a ping for you.";
    },
    async test_screenshot() {
      await new Promise((done) => setTimeout(done, 300));
      if (state !== "idle") throw "Roblox is not running";
      return "Sent, with a ping for you.";
    },
    start() {
      running = true;
      send("started");
      send("overlay", true);
      if (state === "crash") return commands.stop("Roblox lost focus, so the macro stopped");
      bot("log", { level: "info", text: "Started" });
      if (missing) {
        bot("log", { level: "warning", text: "The English (US) language pack is not installed, so the macro cannot read the game." });
        const activity = "Only idling, language pack missing";
        return bot("stats", { task: "idle", activity, money: null, gems: null, crates_bought: 0, upgrades_bought: 0, next_crate_visit: null, language_pack_missing: true });
      }
      bot("pins", pins);
      offers.forEach((o) => bot("crate_seen", o));
      bot("goals_changed", { add: ["Heaven"], remove: ["Gem Luck IV"] });
      bot("log", { level: "success", text: "Bought Faster Conveyor" });
      bot("goals_changed", { add: [], remove: ["Faster Conveyor"] });
      bot("log", { level: "warning", text: "Could not read the price of Nebula Crate, skipping it" });
      bot("log", { level: "error", text: "The shop did not open, trying again" });
      bot("log", { level: "success", text: "Bought Uncommon Crate" });
      const [task, activity] = { crates: ["crates", "Checking crates"], upgrades: ["upgrades", "Buying Heaven"] }[state] ?? ["idle", "Waiting for the restock"];
      bot("stats", { task, activity, money: 9.22e6, gems: 152740, crates_bought: 2, upgrades_bought: 1, next_crate_visit: 526 });
    },
    pause() {
      paused = !paused;
      send("paused", paused);
    },
    stop(error = null) {
      running = paused = false;
      setTimeout(() => send("overlay", false), 2000);
      setTimeout(() => send("finished", { error: typeof error === "string" ? error : null }), 50);
    },
  };

  window.mock = { commands, bot }; // For trying things out in the console.
  window.__TAURI__ = {
    core: { invoke: async (name, args) => commands[name](args) },
    event: { listen: async (name, handler) => void (handlers[name] = handler) },
  };

  // Open the page directly in the state that was asked for.
  const run = () => (document.getElementById("run") ? document.getElementById("run").click() : commands.start());
  if (["running", "crates", "upgrades", "crash", "limited"].includes(state)) addEventListener("load", () => setTimeout(run, 50));
  if (state === "error" || state === "idle") addEventListener("load", () => setTimeout(() => document.getElementById("scan")?.click(), 50));
}
