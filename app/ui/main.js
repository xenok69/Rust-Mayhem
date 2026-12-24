// The control panel. It shows what the Rust side reports and sends back what the player changes.
// Text read from the game only ever goes through textContent, never into HTML.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);

let config = null; // same fields as Config in src/config.rs
let routeExists = true;
let running = false;
let busy = false; // buying something, instead of waiting
let paused = false;
let stopping = false;
let scanning = false;
let activity = "Ready to start";
let error = null; // { text, button, action }
let pins = null; // latest pins, null before the first scan
let nextVisit = null; // time of the next crate visit in milliseconds
let robuxCrates = []; // names of crates that cost Robux, which the macro never buys
let languagePack = { state: "installed" }; // same as LanguagePack in app/src/main.rs
const offers = new Map(); // crate name -> latest offer seen in the shop
const emptyShop = () => ({ slots: new Map(), complete: false, checked: null, visiting: false });
let shop = emptyShop(); // what the crate shop had for sale at the last visit
let past = { sessions: [], cutscenes: [] }; // same as History in src/history.rs
let update = null; // same as Update in app/src/main.rs
let updateOpen = null; // whether the player opened or closed the prompt, null before that
let hasSession = false; // whether the last session belongs to this run of the app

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

/** 26000 -> "7h 13m". Only shows seconds below an hour. */
function runtime(seconds) {
  return duration(seconds < 3600 ? seconds : seconds - (seconds % 60));
}

/** Unix time -> "03:12", or "23 Dec, 03:12" if that was not today. */
function shortTime(seconds) {
  const date = new Date(seconds * 1000);
  const time = date.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });
  if (date.toDateString() === new Date().toDateString()) return time;
  return `${date.toLocaleDateString("en-GB", { day: "numeric", month: "short" })}, ${time}`;
}

const calm = matchMedia("(prefers-reduced-motion: reduce)");

/** Plays a short movement towards how the element looks anyway. */
function animate(element, from, duration) {
  if (!calm.matches && !document.hidden) element.animate([from, {}], { duration, easing: "cubic-bezier(.2, .8, .2, 1)" });
}

const times = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;

function setValue(id, value) {
  const text = String(value ?? "Unknown");
  if ($(id).textContent === text) return;
  // Not the first time, when the page fills up.
  if ($(id).textContent) animate($(id), { opacity: 0, transform: "translateY(7px)" }, 260);
  $(id).textContent = text;
  $(id).classList.toggle("unknown", value == null);
}

function log(level, text) {
  const list = $("log");
  const time = new Date().toLocaleTimeString("en-GB");
  const spokenLevel = level === "info" ? null : el("span", { className: "hidden-text" }, `${level}: `);
  const entry = el("li", { className: level }, el("time", {}, time), el("i"), el("p", {}, spokenLevel, text));
  list.append(entry);
  animate(entry, { opacity: 0, transform: "translateX(-6px)" }, 240);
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

// ---------- Tabs ----------

const tabs = [...document.querySelectorAll('[role="tab"]')];

/** Puts the white shape behind the open tab. The style sheet lets it slide there. */
function markTab() {
  const { offsetLeft, offsetWidth } = tabs.find((tab) => tab.tabIndex === 0);
  const list = tabs[0].parentElement;
  list.style.setProperty("--left", `${offsetLeft}px`);
  list.style.setProperty("--width", `${offsetWidth}px`);
}
// Also when the font has loaded or the window gets narrow.
new ResizeObserver(markTab).observe(tabs[0].parentElement);

function showTab(name) {
  const before = tabs.findIndex((tab) => tab.tabIndex === 0);
  const now = tabs.findIndex((tab) => tab.id === `${name}-tab`);
  tabs.forEach((tab, index) => {
    const selected = index === now;
    tab.setAttribute("aria-selected", selected);
    tab.tabIndex = selected ? 0 : -1;
    $(tab.getAttribute("aria-controls")).hidden = !selected;
  });
  markTab();
  if (name !== "discord") showWebhook(false);
  // The new page comes from the side on which its tab is.
  if (now !== before) animate($(name), { opacity: 0, transform: `translateX(${now > before ? 18 : -18}px)` }, 280);
  // Entries that came in while the log was hidden could not scroll it.
  if (name === "setup" && logFollows) $("log").scrollTop = $("log").scrollHeight;
  if (name === "stats") renderRuntime();
}

tabs.forEach((tab, index) => {
  tab.onclick = () => showTab(tab.id.replace("-tab", ""));
  tab.onkeydown = (event) => {
    const next = { ArrowLeft: index - 1, ArrowRight: index + 1, Home: 0, End: -1 }[event.key];
    if (next == null) return;
    event.preventDefault();
    const target = tabs.at(next % tabs.length);
    target.focus();
    target.click();
  };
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
    $("saved").textContent = "Saved";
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
  document.body.classList.toggle("stopping", stopping);
  document.body.classList.toggle("busy", running && !paused && busy);
  if ($("status").textContent !== activity) {
    animate($("status"), { opacity: 0, transform: "translateY(8px)" }, 320);
    $("status").textContent = activity;
  }
  $("status").title = activity;

  $("run").disabled = !config || stopping || scanning;
  $("run").querySelector("span").textContent = stopping ? "Stopping" : running ? "Stop" : "Start";
  $("run").querySelector("use").setAttribute("href", running ? "#i-square" : "#i-play");
  $("run").querySelector("kbd").textContent = running ? "F3" : "F1";
  $("run").title = running ? "F3 works from anywhere" : "F1 works in Roblox and in this window";
  $("pause").hidden = !running;
  $("pause").disabled = stopping;
  $("pause").querySelector("span").textContent = paused ? "Resume" : "Pause";
  $("pause").querySelector("use").setAttribute("href", paused ? "#i-play" : "#i-pause");
  const unreadable = languagePack.state !== "installed";
  $("scan").disabled = running || scanning || unreadable;
  $("scan").title = unreadable
    ? "Needs the English language pack"
    : running ? "The macro reads the pins itself while it runs" : "";
  $("scan").querySelector("span").textContent = scanning ? "Scanning" : "Scan pins";
  $("panels").inert = !config;
  $("goals").inert = scanning;

  renderUpdate(); // Whether it can restart depends on the macro.
  const note = running ? "You can change things while the macro runs. Everything except the status bar applies on the next start." : null;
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

/** Same rule as Pin::can_buy in src/hud.rs, so Ready means the macro would really buy it. */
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
    const remove = button("x", "Remove", false, () => {
      goals.splice(index, 1);
      goalsChanged();
      announce(`${goal.name} removed`);
    });
    remove.classList.add("remove");

    const row = el(
      "li",
      { draggable: true },
      el("span", { className: "grip", title: "Drag to reorder" }, icon("grip-vertical")),
      // Only upgrades that are switched on count for the order.
      el("span", { className: "rank" }, goal.enabled ? String(++rank) : ""),
      el("div", { className: "goal" }, el("p", { className: "name" }, goal.name), needsLine(pin)),
      ready ? el("span", { className: "ready", title: "The macro can buy this now" }, "Ready") : null,
      el(
        "span",
        { className: "order" },
        button("chevron-up", "Move up", index === 0, () => moveGoal(index, index - 1)),
        button("chevron-down", "Move down", index === goals.length - 1, () => moveGoal(index, index + 1)),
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

  // Slide rows from their old place, so it is clear what moved. New ones fade in.
  for (const row of rows) {
    const oldTop = oldTops.get(row.dataset.name);
    const distance = (oldTop ?? row.offsetTop) - row.offsetTop;
    if (distance !== 0) animate(row, { transform: `translateY(${distance}px)` }, 240);
    else if (oldTop == null && oldTops.size > 0) animate(row, { opacity: 0 }, 300);
  }

  $("no-goals").hidden = goals.length > 0;
  renderAlerts();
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
    else if (offer?.price != null) facts.append(el("span", {}, `${shortNumber(offer.price)} gems`));
    if (!locked && offer?.open_seconds != null) {
      facts.append(el("span", {}, `Opens in ${duration(offer.open_seconds)}`));
    }
    const stock = locked ? null : inShop(rule.name);
    if (stock) facts.append(stock);
    const text = el("div", { className: "goal" }, el("p", { className: "name" }, rule.name), facts.firstChild ? facts : null);
    const control = locked ? el("span", { className: "lock" }, toggle, icon("lock")) : toggle;
    return el("li", { className: locked ? "locked" : "" }, el("label", {}, text, control));
  });

  const focusedName = document.activeElement?.closest("#crates") && document.activeElement.dataset.name;
  $("crates").replaceChildren(...rows);
  if (focusedName) rows.map((r) => r.querySelector("input")).find((i) => i.dataset.name === focusedName)?.focus();

  renderAlerts();
  $("crates-enabled").checked = config.crates_enabled;
  $("crates-enabled").closest("section").classList.toggle("off", !config.crates_enabled);
  $("no-route").hidden = routeExists || !config.crates_enabled;
  $("no-route").querySelector("code").textContent = `cargo run -- record ${config.crate_route}`;
}

/** How many of a crate the shop has, or null while that is not known. */
function inShop(name) {
  const count = [...shop.slots.values()].filter((sold) => sold === name).length;
  // Until every slot was read, it may still turn up.
  if (count === 0 && !shop.complete) return null;
  const { count: before = 0 } = sumTallies(past.sessions, "in_shop").find((t) => t.name === name) ?? {};
  const title = `At the last visit. In the last ${times(past.sessions.length, "session")}, the shop had ${before} of these.`;
  return el("span", { title }, `${count}× in shop`);
}

/** Starts counting anew with every visit, and takes over the full list at its end. */
function shopChanged({ task, stock }) {
  const visiting = task === "crates";
  const before = shop;
  if (visiting && !shop.visiting) shop = { ...emptyShop(), checked: shop.checked };
  // Also without what the macro just bought.
  if (stock && stock.checked !== shop.checked) {
    shop = { slots: new Map(stock.crates.map((c, i) => [i, c.name])), complete: !stock.incomplete, checked: stock.checked };
  }
  shop.visiting = visiting;
  if (shop !== before) renderCrates();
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
  // By slot, because the macro can look at the same one twice.
  if (offer.page) shop.slots.set(offer.page[0], offer.name);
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

// ---------- Alerts for single crates and upgrades ----------

// Same names as Alert in src/config.rs.
const ALERTS = { off: "Off", message: "Message", me: "Ping me", everyone: "Ping @everyone" };
// Same as EVERYONE_CRATE in src/config.rs. Upgrades and all other crates only ping the player.
const EVERYONE_CRATE = "Pandora's Crate";
const ALERT_KINDS = {
  crates: {
    button: "crate-alerts",
    title: "Crate alerts",
    about: "Get a message with a screenshot of the game when the shop sells a crate, or when the macro buys it.",
    item: "Crate",
    columns: [["in_stock", "In stock"], ["bought", "Bought"]],
    // The macro never buys these, and it does not see when they are for sale.
    items: () => config.crates.filter((c) => !robuxCrates.includes(c.name)),
    none: "",
  },
  goals: {
    button: "goal-alerts",
    title: "Upgrade alerts",
    about: "Get a message with a screenshot of the game when the macro buys an upgrade.",
    item: "Upgrade",
    columns: [["bought", "Bought"]],
    items: () => config.goals,
    none: "There are no upgrades in the list yet. Pin some in the game and scan them first.",
  },
};
let alertsOpen = null; // the key of the open one

/** Draws the open window again if its list changed. */
function renderAlerts() {
  if (!alertsOpen) return;
  renderAlertProblems();
  const { items, columns } = ALERT_KINDS[alertsOpen];
  // Only then, because drawing it again would close a menu that the player has open.
  const names = JSON.stringify(items().map((item) => item.name));
  const body = $("alerts").querySelector("tbody");
  if (body.dataset.names === names) return;
  body.dataset.names = names;
  body.replaceChildren(...items().map(({ name }) => {
    const cells = columns.map(([key, label]) => {
      const mayPingEveryone = alertsOpen === "crates" && name === EVERYONE_CRATE;
      const allowed = Object.entries(ALERTS).filter(([value]) => value !== "everyone" || mayPingEveryone);
      const options = allowed.map(([value, text]) => el("option", { value }, text));
      const select = el("select", {}, ...options);
      const find = () => items().find((item) => item.name === name);
      select.value = find()[key] ?? "off";
      select.dataset.alert = select.value;
      select.setAttribute("aria-label", `${name}, ${label}`);
      select.onchange = () => {
        select.dataset.alert = select.value;
        // By name, because the list may be another one by now.
        const item = find();
        if (item) item[key] = select.value;
        renderAlerts();
        changed();
      };
      return el("td", {}, select);
    });
    return el("tr", {}, el("th", { scope: "row" }, name), ...cells);
  }));
  $("alerts").querySelector("table").hidden = items().length === 0;
  $("alerts").querySelector(".none").hidden = items().length > 0;
}

/** Says why an alert would not arrive the way it is set. */
function renderAlertProblems() {
  const { items, columns } = ALERT_KINDS[alertsOpen];
  const pingsMe = items().some((item) => columns.some(([key]) => item[key] === "me"));
  const problems = [
    !config.discord.enabled || !config.discord.webhook ? "Discord is off or has no webhook link, so nothing is sent." : null,
    pingsMe && !config.discord.user_id ? "To ping you, the macro needs your user ID. Enter it in the Discord tab." : null,
    alertsOpen === "crates" && !config.crates_enabled ? "Crates are switched off, so the macro does not visit the shop." : null,
    alertsOpen === "goals" && !config.upgrades_enabled ? "Upgrades are switched off, so the macro does not buy any." : null,
  ].filter((text) => text);
  $("alerts").querySelector(".problems").replaceChildren(...problems.map((text) => el("li", {}, icon("triangle-alert"), text)));
}

function openAlerts(kind) {
  alertsOpen = kind;
  const { title, about, item, columns, none } = ALERT_KINDS[kind];
  const dialog = $("alerts");
  $("alerts-title").textContent = title;
  dialog.querySelector(".about").textContent = about;
  dialog.querySelector(".none").textContent = none;
  const headings = columns.map(([, label]) => el("th", { scope: "col" }, label));
  dialog.querySelector("thead tr").replaceChildren(el("th", { scope: "col" }, item), ...headings);
  delete dialog.querySelector("tbody").dataset.names;
  renderAlerts();
  dialog.showModal();
}

for (const [kind, { button }] of Object.entries(ALERT_KINDS)) $(button).onclick = () => openAlerts(kind);
$("alerts-close").onclick = () => $("alerts").close();
$("alerts").addEventListener("close", () => (alertsOpen = null));
$("alerts").addEventListener("click", (event) => {
  // The dialog has no padding of its own, so this is a click next to it.
  if (event.target === $("alerts")) $("alerts").close();
});

// ---------- What happened in the last sessions ----------

/** Adds up the same list of several sessions. The latest comes first. */
function sumTallies(sessions, list) {
  const sums = new Map();
  for (const { name, count, last } of sessions.flatMap((s) => s[list])) {
    const sum = sums.get(name) ?? { name, count: 0, last: 0 };
    sums.set(name, { name, count: sum.count + count, last: Math.max(sum.last, last) });
  }
  return [...sums.values()].sort((a, b) => b.last - a.last);
}

const total = (tallies) => tallies.reduce((sum, t) => sum + t.count, 0);

// The Rust side only reports the runtime now and then, so go on counting here.
let runtimeBase = 0;
let runtimeSince = null; // when the base was right, in milliseconds. null while it stands still

function currentRuntime() {
  return Math.floor(runtimeBase + (runtimeSince == null ? 0 : (Date.now() - runtimeSince) / 1000));
}

function setRuntime(seconds) {
  runtimeBase = seconds;
  runtimeSince = running && !paused ? Date.now() : null;
}

function renderRuntime() {
  const cell = $("sessions").querySelector(".current .runtime");
  if (!cell || $("stats").hidden) return;
  const seconds = currentRuntime();
  const others = past.sessions.slice(0, -1).reduce((sum, s) => sum + s.seconds, 0);
  cell.textContent = runtime(seconds);
  $("sessions").querySelector("tfoot .runtime").textContent = runtime(others + seconds);
}
setInterval(renderRuntime, 1000);

function historyChanged(history) {
  past = history;
  setRuntime(past.sessions.at(-1)?.seconds ?? 0);
  setValue("biomes-visited", hasSession ? total(past.sessions.at(-1)?.biomes ?? []) : 0);
  renderCrates();
  renderSessions();
  renderCutscenes();
  if (talliesOpen) renderTallies();
}

function renderSessions() {
  const row = (heading, seconds, sessions, className = "") => {
    const cutscenes = sessions.reduce((sum, s) => sum + s.cutscenes, 0);
    const counts = [...["upgrades", "crates", "biomes"].map((list) => total(sumTallies(sessions, list))), cutscenes];
    return el(
      "tr",
      { className },
      el("th", { scope: "row" }, heading),
      el("td", { className: "runtime" }, runtime(seconds)),
      ...counts.map((count) => el("td", { className: count ? "" : "zero" }, String(count))),
    );
  };
  const rows = past.sessions.map((session, i) => {
    const current = running && i === past.sessions.length - 1;
    const heading = el("span", {}, shortTime(session.started), current ? el("span", { className: "ready" }, paused ? "Paused" : "Running") : null);
    return row(heading, session.seconds, [session], current ? "current" : "");
  });
  const sum = past.sessions.reduce((seconds, s) => seconds + s.seconds, 0);
  $("sessions").querySelector("tbody").replaceChildren(...rows.reverse());
  $("sessions").querySelector("tfoot").replaceChildren(row("Total", sum, past.sessions));
  $("sessions").hidden = rows.length === 0;
  $("no-sessions").hidden = rows.length > 0;
  renderRuntime();
}

function renderCutscenes() {
  const rows = past.cutscenes.map(({ block, rarity, time }) => {
    const chance = rarity == null ? "Rarity could not be read" : `1 in ${rarity.toLocaleString("en-US")}`;
    const text = el("div", { className: "goal" }, el("p", { className: "name" }, block ?? "Unknown block"), el("p", { className: "about" }, chance));
    return el("li", {}, text, el("time", {}, shortTime(time)));
  });
  $("cutscenes").replaceChildren(...rows.reverse());
  $("no-cutscenes").hidden = rows.length > 0;
}

// The lists behind the numbers at the top. The keys are the ids of those numbers.
const TALLIES = {
  "upgrades-bought": { title: "Upgrades bought", list: "upgrades", none: "No upgrades bought" },
  "crates-bought": { title: "Crates bought", list: "crates", none: "No crates bought" },
  "biomes-visited": { title: "Biomes visited", list: "biomes", none: "No biomes loaded" },
};
let talliesOpen = null; // the key of the open one
let talliesScope = "session"; // or "all"

function renderTallies() {
  const { title, list, none } = TALLIES[talliesOpen];
  const dialog = $("tallies");
  const all = talliesScope === "all";
  const sessions = all ? past.sessions : hasSession ? past.sessions.slice(-1) : [];
  $("tallies-title").textContent = title;
  dialog.querySelector('[data-scope="all"]').textContent = past.sessions.length > 1 ? `Last ${past.sessions.length} sessions` : "All sessions";
  for (const button of dialog.querySelectorAll("[data-scope]")) {
    button.setAttribute("aria-pressed", button.dataset.scope === talliesScope);
  }
  const rows = sumTallies(sessions, list).map(({ name, count, last }) => {
    return el(
      "li",
      {},
      el("p", { className: "goal name" }, name),
      el("time", { title: "The last time" }, shortTime(last)),
      el("span", { className: "count" }, `${count}×`),
    );
  });
  dialog.querySelector("ol").replaceChildren(...rows);
  dialog.querySelector("ol").hidden = rows.length === 0;
  dialog.querySelector(".none").hidden = rows.length > 0;
  dialog.querySelector(".none").textContent = `${none} ${all ? "in the last sessions" : "in this session"} yet.`;
}

for (const id of Object.keys(TALLIES)) {
  $(id).onclick = () => {
    talliesOpen = id;
    talliesScope = hasSession ? "session" : "all";
    renderTallies();
    $("tallies").showModal();
  };
}
for (const button of $("tallies").querySelectorAll("[data-scope]")) {
  button.onclick = () => {
    talliesScope = button.dataset.scope;
    renderTallies();
  };
}
$("tallies-close").onclick = () => $("tallies").close();
$("tallies").addEventListener("close", () => (talliesOpen = null));
$("tallies").addEventListener("click", (event) => {
  if (event.target === $("tallies")) $("tallies").close();
});

// ---------- New versions ----------

/** A full release opens the prompt by itself. A pre-release only leaves a note to click. */
function renderUpdate() {
  if (!update) return;
  const { current, release, latest_released: latest, step } = update;
  const { state } = step;
  const open = release != null && (updateOpen ?? !release.prerelease);
  const note = $("version").querySelector("button");
  const warning = $("version").querySelector(".unreleased");
  $("current-version").textContent = current;
  $("current-version").title = `This is Rust Mayhem ${current}`;
  warning.hidden = latest == null;
  warning.title = `The latest release is ${latest}. This version is newer, so it may have bugs.`;
  note.hidden = !release || open;
  $("update").hidden = !open;
  if (!release) return;
  const { version, name, notes, prerelease } = release;
  note.querySelector("span").textContent = state === "installed" ? "Restart to update" : prerelease ? `${version} pre-release` : `Update to ${version}`;
  note.title = "See what is new";

  const about = prerelease ? "This is a pre-release, so it may have bugs. " : "";
  const [title, text, button] = {
    idle: [`${name} is available`, `You have ${current}. ${about}The app downloads it and restarts. Your settings and stats stay.`, "Update"],
    downloading: [`Downloading ${version}`, running ? "The macro keeps running." : "The app restarts when it is done.", null],
    installed: [`${version} is installed`, "It starts the next time you open the app.", "Restart now"],
    failed: [`${version} was not installed`, `The update did not work: ${step.reason}.`, "Try again"],
  }[state];
  const card = $("update");
  $("update-title").textContent = title;
  card.querySelector(".text").textContent = text;
  card.querySelector(".notes").textContent = notes;
  card.querySelector(".notes").hidden = state !== "idle" || !notes;
  card.querySelector(".progress").hidden = state !== "downloading";
  card.querySelector("progress").value = step.percent ?? 0;
  card.querySelector(".progress span").textContent = `${step.percent ?? 0}%`;
  $("update-later").hidden = state === "downloading";
  $("update-page").hidden = state !== "failed";
  $("update-install").hidden = button == null;
  $("update-install").textContent = button;
  $("update-install").disabled = state === "installed" && running;
  $("update-install").title = state === "installed" && running ? "Stop the macro first" : "";
}

function updateChanged(now) {
  // Another version is a new question.
  if (now.release?.version !== update?.release?.version) updateOpen = null;
  const before = update?.step.state;
  update = now;
  const { state, reason } = now.step;
  if (before && state !== before) {
    if (state === "installed") log("success", `${now.release.version} is installed`);
    if (state === "failed") log("error", `The update did not work: ${reason}`);
  }
  renderUpdate();
}

function openUpdate(open) {
  updateOpen = open;
  renderUpdate();
  (open ? $("update-install") : $("version").querySelector("button")).focus();
}

$("version").querySelector("button").onclick = () => openUpdate(true);
$("update-later").onclick = () => openUpdate(false);
for (const id of ["update-page", "open-releases"]) $(id).onclick = () => invoke("open_releases");
$("update-install").onclick = async () => {
  // The app closes at the end of this, so nothing may be left to save.
  if (unsaved && !(await save())) return;
  if (update.step.state !== "installed") return invoke("install_update");
  try {
    await invoke("restart");
  } catch (reason) {
    showError({ text: `The app could not restart: ${reason}. Close it and open it again.` });
  }
};

// ---------- Language pack ----------

function renderLanguagePack() {
  const { state, percent, reason } = languagePack;
  const pack = $("pack");
  const [title, text, button] = {
    installed: ["", "", null],
    missing: [
      "Windows is missing the English language pack",
      "The macro reads the text in the game with it. It is an optional part of Windows. You can start without it, but then the macro only holds space and notices cutscenes.",
      "Install",
    ],
    asking: ["Waiting for your permission", "Windows asks whether PowerShell may install the language pack.", null],
    installing: ["Downloading and installing the English language pack", "If you close the app, a terminal shows the rest.", null],
    restart: ["The English language pack is installed", "Restart your computer to finish. Until then the macro only idles.", null],
    failed: ["The English language pack was not installed", reason, "Try again"],
  }[state];
  pack.hidden = state === "installed";
  pack.dataset.state = state;
  $("pack-title").textContent = title;
  pack.querySelector("p").textContent = text;
  pack.querySelector(".progress").hidden = state !== "installing";
  pack.querySelector("progress").value = percent ?? 0;
  pack.querySelector(".progress span").textContent = `${percent ?? 0}%`;
  pack.querySelector("button").hidden = button == null;
  pack.querySelector("button span").textContent = button;
}

function languagePackChanged(now) {
  const before = languagePack.state;
  languagePack = now;
  if (now.state !== before) {
    if (now.state === "installed") log("success", "The English language pack is installed");
    if (now.state === "restart") log("warning", "The English language pack is installed. Restart your computer to finish.");
    if (now.state === "failed") log("error", `The English language pack was not installed: ${now.reason}`);
  }
  renderLanguagePack();
  renderStatus();
}

$("pack").querySelector("button").onclick = () => invoke("install_language_pack");

// ---------- What the player does ----------

$("run").onclick = async () => {
  if (!running) return start();
  stoppingNow();
  await invoke("stop"); // The "finished" event does the rest.
};
$("pause").onclick = () => invoke("pause");

// The Rust side listens for these keys. Here they would open the browser's own search or help.
window.addEventListener("keydown", (event) => {
  if (["F1", "F2", "F3"].includes(event.key)) event.preventDefault();
});

async function start() {
  if (!readLimits()) {
    showTab("setup");
    document.querySelector('.limits [aria-invalid="true"]').focus();
    return;
  }
  if (!(await save())) return;
  // Set before the call, because a run that fails at once can finish before the call returns.
  running = true;
  busy = false;
  shop = emptyShop();
  renderCrates();
  hasSession = true;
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

/** Shows the webhook link or hides it behind dots. */
function showWebhook(shown) {
  $("webhook").type = shown ? "text" : "password";
  const eye = $("webhook-eye");
  eye.title = shown ? "Hide the link" : "Show the link";
  eye.setAttribute("aria-label", shown ? "Hide the webhook link" : "Show the webhook link");
  eye.querySelector("use").setAttribute("href", shown ? "#i-eye-off" : "#i-eye");
}
$("webhook-eye").onclick = () => showWebhook($("webhook").type === "password");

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
        ? "The number for you must be 1M or more, like 5M."
        : everyone === undefined
          ? "The number for @everyone must be 100M or more, like 500M."
          : idMissing
            ? "To ping you, the macro needs your user ID."
            : "";

  if (urlValid) discord.webhook = url;
  if (idValid) discord.user_id = userId;
  if (me !== undefined) discord.ping_me_from = me;
  if (everyone !== undefined) discord.ping_everyone_from = everyone;
  $("discord-enabled").closest("section").classList.toggle("off", !discord.enabled);
  if (alertsOpen) renderAlertProblems();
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

// ---------- Private server ----------

let opening = false;

/** Same rule as PrivateServer::from_link in src/server.rs. */
function isServerLink(text) {
  if (!text.startsWith("https://") || !URL.canParse(text)) return false;
  const url = new URL(text);
  if (!["www.roblox.com", "roblox.com"].includes(url.host)) return false;
  const path = url.pathname.split("/").filter(Boolean);
  if (path.length > 1 && !["games", "share", "share-links"].includes(path[0])) path.shift();
  const value = (name) => [...url.searchParams].find(([key]) => key.toLowerCase() === name)?.[1] ?? "";
  const isCode = (code) => /^[\w-]+$/.test(code);
  if (path.length === 1 && path[0].startsWith("share")) return value("type").toLowerCase() === "server" && isCode(value("code"));
  return path[0] === "games" && /^\d+$/.test(path[1] ?? "") && isCode(value("privateserverlinkcode"));
}

/** Checks the link. A good one goes into the config, a bad one is marked. */
function readServer() {
  const link = $("server-link").value.trim();
  const valid = link === "" || isServerLink(link);
  $("server-link").setAttribute("aria-invalid", !valid);
  $("server-error").textContent = valid ? "" : "This is not a private server link. It starts with https://www.roblox.com/share or /games.";
  if (valid) config.private_server = link;
  $("server-open").disabled = opening || running || link === "" || !valid;
  return valid;
}

$("server-link").oninput = () => {
  $("server-result").textContent = "";
  const valid = readServer();
  changed();
  if (!valid) $("saved").textContent = "Not saved yet";
};

$("server-open").onclick = async () => {
  if (!(await save())) return;
  opening = true;
  readServer();
  $("server-result").className = "";
  $("server-result").textContent = "Opening";
  try {
    await invoke("open_private_server");
    $("server-result").textContent = "Roblox is opening. This can take a moment.";
  } catch (reason) {
    $("server-result").className = "error";
    $("server-result").textContent = `Not opened: ${reason}`;
  }
  opening = false;
  readServer();
};

// ---------- What the Rust side reports ----------

function finished(reason) {
  setRuntime(currentRuntime());
  running = false;
  paused = false;
  stopping = false;
  runtimeSince = null;
  renderSessions();
  nextVisit = null;
  activity = reason ? "Stopped by a problem" : "Stopped";
  log(reason ? "error" : "info", reason ? `Stopped: ${reason}` : "Stopped");
  showError(reason ? { text: `The macro stopped: ${reason}` } : null);
  renderCountdown();
  if (unsaved) save();
}

/** The run ends soon, by F3 or the button. Shown at once, so that the player sees it worked. */
function stoppingNow() {
  if (!running || stopping) return;
  stopping = true;
  activity = "Stopping";
  renderStatus();
}

function pauseChanged(now) {
  const seconds = currentRuntime();
  paused = now;
  busy = false; // until the next report
  setRuntime(seconds);
  renderSessions();
  activity = paused ? "Paused" : "Continuing";
  renderStatus();
}

function botEvent({ type, data }) {
  if (type === "log") {
    log(data.level, data.text);
  } else if (type === "stats") {
    // A last report can still arrive just after the player paused or stopped.
    if (!paused && !stopping) activity = data.activity || "Running";
    busy = data.task !== "idle";
    renderStatus();
    renderStats(data);
    shopChanged(data);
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
  updateChanged(await invoke("get_update"));
  try {
    const state = await invoke("get_state");
    config = state.config;
    running = hasSession = state.running;
    paused = state.paused;
    routeExists = state.route_exists;
    robuxCrates = state.robux_crates;
    languagePack = state.language_pack;
    activity = paused ? "Paused" : running ? "Running" : "Ready to start";
    $("gem-reserve").value = shortExact(config.gem_reserve);
    $("max-crates").value = config.max_crates_per_visit;
    $("overlay").checked = config.overlay;
    $("overlay").disabled = false;
    renderStatus();
    renderLanguagePack();
    renderGoals();
    renderCrates();
    showDiscord();
    $("server-link").value = config.private_server;
    readServer();
    renderStats({ upgrades_bought: 0, crates_bought: 0 });
    const { history, warning } = await invoke("get_history");
    historyChanged(history);
    if (warning) log("warning", warning);
  } catch (reason) {
    activity = "Settings could not be read";
    renderStats({});
    setValue("biomes-visited", null);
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
  const state = await invoke("get_state");
  routeExists = state.route_exists;
  renderCrates();
  // It may have been installed in the Windows settings.
  if (state.language_pack.state !== languagePack.state) languagePackChanged(state.language_pack);
});

(async () => {
  await listen("bot", (event) => botEvent(event.payload));
  await listen("history", (event) => historyChanged(event.payload));
  await listen("update", (event) => updateChanged(event.payload));
  await listen("paused", (event) => pauseChanged(event.payload));
  await listen("start-pressed", () => {
    if (!running && !$("run").disabled) start();
  });
  await listen("language-pack", (event) => languagePackChanged(event.payload));
  await listen("stopping", stoppingNow);
  await listen("finished", (event) => finished(event.payload.error));
  await load();
})();
