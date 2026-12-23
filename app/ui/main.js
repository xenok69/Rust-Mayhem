// The control panel. It shows what the Rust side reports and sends back what the player changes.
// Text read from the game only ever goes through textContent, never into HTML.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);

let config = null; // same fields as Config in src/config.rs
let routeExists = true;
let running = false;
let paused = false;
let task = "idle"; // or "crates" or "upgrades"
let stopping = false;
let scanning = false;
let activity = "Ready to start";
let error = null; // { text, button, action }
let pins = null; // latest pins, null before the first scan
let nextVisit = null; // time of the next crate visit in milliseconds
let robuxCrates = []; // names of crates that cost Robux, which the macro never buys
const offers = new Map(); // crate name -> latest offer seen in the shop

// ---------- Small helpers ----------

/** Creates an element: el("li", { className: "x" }, "text", otherElement) */
function el(tag, properties, ...children) {
  const element = Object.assign(document.createElement(tag), properties);
  element.append(...children.filter((child) => child != null));
  return element;
}

function icon(name) {
  const svgNamespace = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(svgNamespace, "svg");
  const use = document.createElementNS(svgNamespace, "use");
  svg.setAttribute("class", "icon");
  svg.setAttribute("aria-hidden", "true");
  use.setAttribute("href", `#i-${name}`);
  svg.append(use);
  return svg;
}

const UNITS = { K: 1e3, M: 1e6, B: 1e9, T: 1e12 };

/** 9220000 -> "9.22M", like the game writes it. Rounds down, so it never promises too much. */
function shortNumber(value) {
  const [unit, size] = Object.entries(UNITS).findLast(([, size]) => value >= size) ?? ["", 1];
  return Math.floor((value / size) * 100 + 1e-6) / 100 + unit;
}

/** "152.74K" -> 152740. Returns null if it is not a number. */
function parseNumber(text) {
  const match = text.trim().replaceAll(",", "").match(/^(\d+(?:\.\d+)?)\s*([KMBT]?)$/i);
  return match && Number(match[1]) * (UNITS[match[2].toUpperCase()] ?? 1);
}

/** 5400 -> "1h 30m" */
function duration(seconds) {
  const parts = [[Math.floor(seconds / 3600), "h"], [Math.floor(seconds / 60) % 60, "m"], [seconds % 60, "s"]];
  return parts.filter(([n]) => n > 0).map(([n, unit]) => n + unit).join(" ") || "0s";
}

function setValue(id, text) {
  $(id).textContent = text ?? "Unknown";
  $(id).classList.toggle("unknown", text == null);
}

function log(level, text) {
  const list = $("log");
  const time = new Date().toLocaleTimeString("en-GB");
  const spokenLevel = level === "info" ? null : el("span", { className: "hidden-text" }, `${level}: `);
  list.append(el("li", { className: level }, el("time", {}, time), el("i"), el("p", {}, spokenLevel, text)));
  while (list.children.length > 500) list.firstChild.remove();
  if (logFollows) list.scrollTop = list.scrollHeight;
}

// Show the newest entry, unless the player scrolled up to read older ones.
let logFollows = true;
$("log").addEventListener("scroll", () => {
  const list = $("log");
  logFollows = list.scrollHeight - list.scrollTop - list.clientHeight < 30;
});
window.addEventListener("resize", () => {
  if (logFollows) $("log").scrollTop = $("log").scrollHeight;
});

// ---------- Saving ----------

let unsaved = false;
let saveTimer = null;

function changed() {
  unsaved = true;
  $("saved").textContent = "";
  clearTimeout(saveTimer);
  saveTimer = setTimeout(save, 250);
}

/** Returns true if everything is saved. */
async function save() {
  clearTimeout(saveTimer);
  // A scan also changes the config, so wait until it is done. It calls save() at the end.
  if (!unsaved || scanning) return !unsaved;
  unsaved = false;
  try {
    await invoke("save_config", { config });
    $("saved").textContent = running ? "Saved for the next start" : "Saved";
    if (error?.isSaveError) showError(null);
    return true;
  } catch (reason) {
    unsaved = true;
    showError({ text: `Your changes are not saved: ${reason}`, button: "Try again", action: save, isSaveError: true });
    return false;
  }
}

// ---------- Header, stats and messages ----------

function showError(newError) {
  error = newError;
  renderStatus();
}

function renderStatus() {
  document.body.classList.toggle("running", running);
  document.body.classList.toggle("paused", paused);
  document.body.dataset.task = task;
  $("status").textContent = activity;
  $("status").title = activity;

  $("run").disabled = !config || stopping || scanning;
  $("run").querySelector("span").textContent = stopping ? "Stopping" : running ? "Stop" : "Start";
  $("run").querySelector("use").setAttribute("href", running ? "#i-stop" : "#i-play");
  $("run").querySelector("kbd").textContent = running ? "F3" : "F1";
  $("run").title = running ? "F3 works from anywhere" : "F1 works in Roblox and in this window";
  $("pause").hidden = !running;
  $("pause").disabled = stopping;
  $("pause").querySelector("span").textContent = paused ? "Resume" : "Pause";
  $("pause").querySelector("use").setAttribute("href", paused ? "#i-play" : "#i-pause");
  $("scan").disabled = running || scanning;
  $("scan").title = running ? "The macro reads the pins itself while it runs" : "";
  $("scan").querySelector("span").textContent = scanning ? "Scanning" : "Scan pins";
  $("panels").inert = !config;
  $("goals").inert = scanning;

  const note = running ? "You can change things while the macro runs. Upgrades, crates and Discord apply on the next start." : null;
  $("notice").hidden = !error && !note;
  $("notice").className = error ? "error" : "";
  $("notice").querySelector("p").textContent = error?.text ?? note;
  $("notice").querySelector("button").hidden = !error;
  $("notice").querySelector("button").textContent = error?.button ?? "Dismiss";
}

function renderStats(stats) {
  setValue("money", stats.money == null ? null : shortNumber(stats.money));
  setValue("gems", stats.gems == null ? null : shortNumber(stats.gems));
  setValue("upgrades-bought", stats.upgrades_bought);
  setValue("crates-bought", stats.crates_bought);
  nextVisit = stats.next_crate_visit == null ? null : Date.now() + stats.next_crate_visit * 1000;
  renderCountdown();
}

function renderCountdown() {
  const noVisit = running && config.crates_enabled ? "Unknown" : "Not planned";
  const text = nextVisit == null ? noVisit : timeUntil(nextVisit);
  if ($("next-visit").textContent === text) return;
  $("next-visit").textContent = text;
  $("next-visit").classList.toggle("unknown", nextVisit == null);
}

// The Rust side only reports the time now and then, so count down here in between.
// More often than once a second, so that no second is skipped.
setInterval(renderCountdown, 250);

// ---------- Upgrades ----------

/** Same rule as Pin::can_buy in src/hud.rs, so READY means the macro would really buy it. */
function isReady(pin) {
  const count = pin.requirements.length;
  const headerAgrees = pin.header?.[0] === count && pin.header?.[1] === count;
  return headerAgrees && count > 0 && pin.requirements.every((r) => r.ready);
}

/** The line below an upgrade's name, or null if there is nothing to say. */
function needsLine(pin) {
  if (!pins) return null;
  if (!pin) return el("p", { className: "needs" }, "Not pinned in the game");
  if (isReady(pin)) return null;
  const missing = pin.requirements.filter((r) => !r.ready);
  if (missing.length === 0) return el("p", { className: "needs" }, "Requirements could not be read");
  const line = el("p", { className: "needs" }, "Needs ");
  missing.forEach((r, i) => {
    const amount = r.amount ? ` ${shortNumber(r.amount[0])}/${shortNumber(r.amount[1])}` : "";
    line.append(i > 0 ? ", " : "", el("span", {}, r.name + amount));
  });
  return line;
}

function renderGoals() {
  const goals = config.goals;
  const list = $("goals");
  const oldTops = new Map([...list.children].map((row) => [row.dataset.name, row.offsetTop]));
  let rank = 0;

  const rows = goals.map((goal, index) => {
    const pin = pins?.find((p) => p.name === goal.name);
    const ready = pin != null && isReady(pin);
    const button = (name, label, disabled, onclick) => {
      const result = el("button", { type: "button", disabled, onclick, title: label }, icon(name));
      result.setAttribute("aria-label", `${label}: ${goal.name}`);
      result.dataset.action = name;
      return result;
    };
    const toggle = el("input", { type: "checkbox", checked: goal.enabled });
    toggle.setAttribute("role", "switch");
    toggle.setAttribute("aria-label", `Buy ${goal.name}`);
    toggle.dataset.action = "toggle";
    toggle.onchange = () => {
      goal.enabled = toggle.checked;
      goalsChanged();
    };
    const remove = button("close", "Remove", false, () => {
      goals.splice(index, 1);
      goalsChanged();
      announce(`${goal.name} removed`);
    });
    remove.classList.add("remove");

    const row = el(
      "li",
      { draggable: true },
      el("span", { className: "grip", title: "Drag to reorder" }, icon("grip")),
      // Only upgrades that are switched on count for the order.
      el("span", { className: "hex" }, goal.enabled ? String(++rank) : ""),
      el("div", { className: "goal" }, el("p", { className: "name" }, goal.name), needsLine(pin)),
      ready ? el("span", { className: "ready" }, "READY") : null,
      el(
        "span",
        { className: "order" },
        button("up", "Move up", index === 0, () => moveGoal(index, index - 1)),
        button("down", "Move down", index === goals.length - 1, () => moveGoal(index, index + 1)),
      ),
      toggle,
      remove,
    );
    row.dataset.name = goal.name;
    row.classList.toggle("is-ready", ready && goal.enabled);
    row.classList.toggle("is-off", !goal.enabled);
    return row;
  });

  // Keep the keyboard focus on the same button of the same upgrade.
  const focused = document.activeElement;
  const focusedName = focused?.closest("#goals li")?.dataset.name;
  const scrollTop = list.scrollTop;
  list.replaceChildren(...rows);
  list.scrollTop = scrollTop;
  if (focusedName != null) {
    const row = rows.find((r) => r.dataset.name === focusedName);
    const same = row?.querySelector(`[data-action="${focused.dataset.action}"]`);
    const target = same && !same.disabled ? same : (row ?? rows[0])?.querySelector("button:enabled, input");
    (target ?? $("scan")).focus();
  }

  // Slide rows from their old place, so it is clear what moved.
  if (!matchMedia("(prefers-reduced-motion: reduce)").matches) {
    for (const row of rows) {
      const distance = (oldTops.get(row.dataset.name) ?? row.offsetTop) - row.offsetTop;
      if (distance !== 0) {
        row.animate([{ transform: `translateY(${distance}px)` }, { transform: "none" }], { duration: 160, easing: "ease-out" });
      }
    }
  }

  $("no-goals").hidden = goals.length > 0;
  $("upgrades-enabled").checked = config.upgrades_enabled;
  $("upgrades-enabled").closest("section").classList.toggle("off", !config.upgrades_enabled);
}

function goalsChanged() {
  renderGoals();
  changed();
}

function moveGoal(from, to) {
  if (from === to) return;
  const [goal] = config.goals.splice(from, 1);
  config.goals.splice(to, 0, goal);
  goalsChanged();
  announce(`${goal.name} is now number ${to + 1} of ${config.goals.length}`);
}

/** Tells screen readers about a change. */
function announce(text) {
  $("announce").textContent = text;
}

let dragged = null; // the row being dragged

/** Where the dragged row would land: a row, and whether it goes after it. */
function dropTarget(event) {
  const rows = [...$("goals").children];
  const row = rows.find((r) => event.clientY < r.getBoundingClientRect().bottom) ?? rows.at(-1);
  const box = row.getBoundingClientRect();
  return { row, after: event.clientY > box.top + box.height / 2 };
}

function clearDropMark() {
  for (const row of $("goals").children) row.classList.remove("drop-before", "drop-after");
}

$("goals").addEventListener("dragstart", (event) => {
  dragged = event.target.closest("li");
  event.dataTransfer.effectAllowed = "move";
  event.dataTransfer.setData("text/plain", dragged.dataset.name);
  dragged.classList.add("dragged");
});
$("goals").addEventListener("dragover", (event) => {
  if (!dragged) return;
  event.preventDefault();
  clearDropMark();
  const { row, after } = dropTarget(event);
  if (row !== dragged) row.classList.add(after ? "drop-after" : "drop-before");
});
$("goals").addEventListener("drop", (event) => {
  if (!dragged) return;
  event.preventDefault();
  const { row, after } = dropTarget(event);
  const rows = [...$("goals").children];
  // The list may have been drawn again during the drag, so go by name.
  const from = rows.findIndex((r) => r.dataset.name === dragged.dataset.name);
  const to = rows.indexOf(row) + (after ? 1 : 0);
  if (from >= 0) moveGoal(from, to > from ? to - 1 : to);
});
document.addEventListener("dragend", () => {
  dragged?.classList.remove("dragged");
  dragged = null;
  clearDropMark();
});

// ---------- Crates ----------

function renderCrates() {
  const rows = config.crates.map((rule) => {
    const offer = offers.get(rule.name);
    const locked = robuxCrates.includes(rule.name);
    const toggle = el("input", { type: "checkbox", checked: rule.buy && !locked, disabled: locked });
    toggle.setAttribute("role", "switch");
    toggle.dataset.name = rule.name;
    toggle.onchange = () => {
      rule.buy = toggle.checked;
      changed();
    };
    const facts = el("p", { className: "facts" });
    if (locked) facts.append("Costs Robux, so the macro never buys it");
    else if (offer?.price != null) facts.append(icon("gem"), shortNumber(offer.price));
    if (!locked && offer?.open_seconds != null) {
      facts.append(el("span", { className: facts.firstChild ? "opens" : "" }, `Opens in ${duration(offer.open_seconds)}`));
    }
    const text = el("div", { className: "goal" }, el("p", { className: "name" }, rule.name), facts.firstChild ? facts : null);
    const control = locked ? el("span", { className: "lock" }, toggle, icon("lock")) : toggle;
    return el("li", { className: locked ? "locked" : "" }, el("label", {}, icon("crate"), text, control));
  });

  const focusedName = document.activeElement?.closest("#crates") && document.activeElement.dataset.name;
  $("crates").replaceChildren(...rows);
  if (focusedName) rows.map((r) => r.querySelector("input")).find((i) => i.dataset.name === focusedName)?.focus();

  $("crates-enabled").checked = config.crates_enabled;
  $("crates-enabled").closest("section").classList.toggle("off", !config.crates_enabled);
  $("no-route").hidden = routeExists || !config.crates_enabled;
  $("no-route").querySelector("code").textContent = `cargo run -- record ${config.crate_route}`;
}

/** Checks both number fields. Good values go into the config, bad ones are marked. */
function readLimits() {
  const gems = parseNumber($("gem-reserve").value);
  const most = parseNumber($("max-crates").value);
  const gemsValid = gems != null;
  const mostValid = Number.isInteger(most) && most >= 1 && most <= 999;
  $("gem-reserve").setAttribute("aria-invalid", !gemsValid);
  $("max-crates").setAttribute("aria-invalid", !mostValid);
  $("limits-error").textContent = !gemsValid
    ? "Gems to keep must be a number like 500 or 12.5K."
    : !mostValid
      ? "Most per visit must be a whole number from 1 to 999."
      : "";
  if (gemsValid) config.gem_reserve = gems;
  if (mostValid) config.max_crates_per_visit = most;
  return gemsValid && mostValid;
}

function crateSeen(offer) {
  if (!offer.name) return;
  offers.set(offer.name, offer);
  // The Rust side adds and saves new crates the same way.
  if (!config.crates.some((c) => c.name === offer.name)) config.crates.push({ name: offer.name, buy: false });
  renderCrates();
}

/** The Rust side changes and saves its own list the same way. */
function goalsUpdated({ add, remove }) {
  config.goals = config.goals.filter((g) => !remove.includes(g.name));
  for (const name of add) {
    if (!config.goals.some((g) => g.name === name)) config.goals.push({ name, enabled: true });
  }
  // The rows on screen belong to the old list, so a drag cannot go on.
  dragged = null;
  clearDropMark();
  renderGoals();
}

// ---------- What the player does ----------

$("run").onclick = async () => {
  if (!running) return start();
  stopping = true;
  renderStatus();
  await invoke("stop"); // The "finished" event does the rest.
};
$("pause").onclick = () => invoke("pause");

// The Rust side listens for these keys. Here they would open the browser's own search or help.
window.addEventListener("keydown", (event) => {
  if (["F1", "F2", "F3"].includes(event.key)) event.preventDefault();
});

async function start() {
  if (!readLimits()) {
    document.querySelector('.limits [aria-invalid="true"]').focus();
    return;
  }
  if (!(await save())) return;
  // Set before the call, because a run that fails at once can finish before the call returns.
  running = true;
  task = "idle";
  activity = "Starting";
  showError(null);
  renderCountdown();
  try {
    await invoke("start");
  } catch (reason) {
    finished(`${reason}`);
  }
}

$("scan").onclick = async () => {
  if (!(await save())) return;
  scanning = true;
  showError(null);
  try {
    const before = config.goals.map((g) => g.name);
    const result = await invoke("scan_pins");
    pins = result.pins;
    config.goals = result.config.goals;
    renderGoals();
    if (pins.length === 0) {
      log("warning", "No pins found. Pin upgrades in the game, then scan again.");
    } else {
      const after = config.goals.map((g) => g.name);
      const added = after.filter((name) => !before.includes(name)).length;
      const removed = before.filter((name) => !after.includes(name)).length;
      log("success", `Pins found: ${pins.length}, added to the list: ${added}, removed: ${removed}`);
    }
  } catch (reason) {
    log("error", `Scan failed: ${reason}`);
    showError({ text: `Scan failed: ${reason}` });
  }
  scanning = false;
  renderStatus();
  save();
};

$("notice").querySelector("button").onclick = () => {
  const action = error?.action;
  showError(null);
  action?.();
};

$("upgrades-enabled").onchange = (event) => {
  config.upgrades_enabled = event.target.checked;
  goalsChanged();
};
$("crates-enabled").onchange = (event) => {
  config.crates_enabled = event.target.checked;
  renderCrates();
  changed();
};
$("overlay").onchange = (event) => {
  config.overlay = event.target.checked;
  changed();
};
for (const id of ["gem-reserve", "max-crates"]) {
  $(id).oninput = () => {
    if (readLimits()) changed();
    else $("saved").textContent = "Not saved yet";
  };
}

// ---------- Discord ----------

// Same rule as webhook_url in src/discord.rs.
const WEBHOOK = /^https:\/\/(?:(?:ptb|canary)\.)?discord(?:app)?\.com\/api\/(?:v\d+\/)?webhooks\/\d+\/[\w-]+$/;
// Same as PING_ME_LEAST and PING_EVERYONE_LEAST in src/config.rs.
const PING_ME_LEAST = 1e6;
const PING_EVERYONE_LEAST = 100e6;
const discordSwitches = document.querySelectorAll("[data-discord]");
let testing = false;

/** Fills in the whole panel from the config. */
function showDiscord() {
  const discord = config.discord;
  const rarity = (value) => (value == null ? "" : shortExact(value));
  $("webhook").value = discord.webhook;
  $("user-id").value = discord.user_id;
  $("ping-me").value = rarity(discord.ping_me_from);
  $("ping-everyone").value = rarity(discord.ping_everyone_from);
  $("discord-enabled").checked = discord.enabled;
  for (const input of discordSwitches) input.checked = discord[input.dataset.discord];
  readDiscord();
}

/** "" -> null (never), "1M" -> 1000000, anything else or less than `least` -> undefined */
function parseRarity(text, least) {
  if (text.trim() === "") return null;
  const value = Math.round(parseNumber(text) ?? 0);
  return value >= least && value <= Number.MAX_SAFE_INTEGER ? value : undefined;
}

/** Checks the text fields. Good values go into the config, bad ones are marked. */
function readDiscord() {
  const discord = config.discord;
  const url = $("webhook").value.trim();
  const userId = $("user-id").value.trim();
  const me = parseRarity($("ping-me").value, PING_ME_LEAST);
  const everyone = parseRarity($("ping-everyone").value, PING_EVERYONE_LEAST);

  const urlMissing = url === "" && discord.enabled;
  const urlValid = url === "" || WEBHOOK.test(url);
  const idMissing = userId === "" && me != null;
  const idValid = userId === "" || /^\d{17,20}$/.test(userId);
  $("webhook").setAttribute("aria-invalid", !urlValid || urlMissing);
  $("webhook-error").textContent = !urlValid ? "This is not a Discord webhook link." : urlMissing ? "Nothing is sent without a webhook link." : "";
  $("ping-me").setAttribute("aria-invalid", me === undefined);
  $("ping-everyone").setAttribute("aria-invalid", everyone === undefined);
  $("user-id").setAttribute("aria-invalid", !idValid || idMissing);
  $("pings-error").textContent =
    !idValid
      ? "A user ID is a number with 17 to 20 digits, not your name."
      : me === undefined
        ? "Ping yourself needs a number from 1M up, like 5M."
        : everyone === undefined
          ? "Ping @everyone needs a number from 100M up, like 500M."
          : idMissing
            ? "To ping you, the macro needs your user ID."
            : "";

  if (urlValid) discord.webhook = url;
  if (idValid) discord.user_id = userId;
  if (me !== undefined) discord.ping_me_from = me;
  if (everyone !== undefined) discord.ping_everyone_from = everyone;
  $("discord").classList.toggle("off", !discord.enabled);
  for (const id of ["discord-test", "screenshot-test"]) $(id).disabled = testing || url === "" || !urlValid;
  return urlValid && idValid && me !== undefined && everyone !== undefined;
}

function discordChanged() {
  $("discord-result").textContent = "";
  const valid = readDiscord();
  changed();
  if (!valid) $("saved").textContent = "Not saved yet";
}

for (const id of ["webhook", "user-id", "ping-me", "ping-everyone"]) $(id).oninput = discordChanged;
$("discord-enabled").onchange = (event) => {
  config.discord.enabled = event.target.checked;
  discordChanged();
};
for (const input of discordSwitches) {
  input.onchange = () => {
    config.discord[input.dataset.discord] = input.checked;
    discordChanged();
  };
}

async function sendTest(command) {
  if (!(await save())) return;
  testing = true;
  readDiscord();
  $("discord-result").className = "";
  $("discord-result").textContent = "Sending";
  try {
    const result = await invoke(command);
    $("discord-result").textContent = config.discord.enabled ? result : `${result} Switch Discord on to get messages.`;
  } catch (reason) {
    $("discord-result").className = "error";
    $("discord-result").textContent = `Not sent: ${reason}`;
  }
  testing = false;
  readDiscord();
}
$("discord-test").onclick = () => sendTest("test_discord");
$("screenshot-test").onclick = () => sendTest("test_screenshot");

// ---------- What the Rust side reports ----------

function finished(reason) {
  running = false;
  paused = false;
  stopping = false;
  nextVisit = null;
  activity = reason ? "Stopped by a problem" : "Stopped";
  log(reason ? "error" : "info", reason ? `Stopped: ${reason}` : "Stopped");
  showError(reason ? { text: `The macro stopped: ${reason}` } : null);
  renderCountdown();
  if (unsaved) save();
}

function pauseChanged(now) {
  paused = now;
  activity = paused ? "Paused" : "Continuing";
  renderStatus();
}

function botEvent({ type, data }) {
  if (type === "log") {
    log(data.level, data.text);
  } else if (type === "stats") {
    // A last report can still arrive just after the player paused.
    if (!paused) {
      activity = data.activity || "Running";
      task = data.task;
    }
    renderStatus();
    renderStats(data);
  } else if (type === "pins") {
    pins = data;
    // Drawing the list again would cancel a drag. The next pins update it anyway.
    if (!dragged) renderGoals();
  } else if (type === "goals_changed") {
    goalsUpdated(data);
  } else if (type === "crate_seen") {
    crateSeen(data);
  }
}

async function load() {
  try {
    const state = await invoke("get_state");
    config = state.config;
    running = state.running;
    paused = state.paused;
    routeExists = state.route_exists;
    robuxCrates = state.robux_crates;
    activity = paused ? "Paused" : running ? "Running" : "Ready to start";
    $("gem-reserve").value = shortExact(config.gem_reserve);
    $("max-crates").value = config.max_crates_per_visit;
    $("overlay").checked = config.overlay;
    $("overlay").disabled = false;
    renderStatus();
    renderGoals();
    renderCrates();
    showDiscord();
    renderStats({ upgrades_bought: 0, crates_bought: 0 });
  } catch (reason) {
    activity = "Settings could not be read";
    renderStats({});
    showError({
      text: `${reason}. Fix the file, or delete it to begin with new settings. It was not changed.`,
      button: "Try again",
      action: load,
    });
  }
}

/** 12500 -> "12.5K", but only if that loses nothing. */
function shortExact(value) {
  const text = shortNumber(value);
  return parseNumber(text) === value ? text : String(value);
}

// The route may have been recorded in the meantime.
window.addEventListener("focus", async () => {
  if (!config) return;
  routeExists = (await invoke("get_state")).route_exists;
  renderCrates();
});

(async () => {
  await listen("bot", (event) => botEvent(event.payload));
  await listen("paused", (event) => pauseChanged(event.payload));
  await listen("start-pressed", () => {
    if (!running && !$("run").disabled) start();
  });
  await listen("finished", (event) => finished(event.payload.error));
  await load();
})();
