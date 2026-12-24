// The small window above the game. It only shows what the Rust side reports, which also
// decides when it opens and closes.

const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

const HINTS = ["Stop the macro with F3", "Pause and unpause the macro with F2"];
const HINT_MS = 5000; // for each of them
const calm = matchMedia("(prefers-reduced-motion: reduce)");

let nextVisit = null; // time of the next crate visit in milliseconds
let paused = false;
let stopping = false;
let hintTimer = null;

function show(activity, state = "") {
  $("content").className = state;
  setText($("activity"), activity);
}

function setText(element, text) {
  if (element.textContent === text) return;
  element.textContent = text;
  if (!calm.matches) element.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 300 });
}

/** Makes a pill as wide as what is in it, or closes it. The style sheet animates the change. */
function fit(pill) {
  const width = Math.ceil(pill.firstElementChild.getBoundingClientRect().width);
  pill.style.width = pill.classList.contains("open") ? `${width}px` : "0";
}

function setOpen(pill, open) {
  pill.classList.toggle("open", open);
  fit(pill);
}

function renderCountdown() {
  $("visit").hidden = nextVisit == null;
  if (nextVisit == null) return;
  const text = timeUntil(nextVisit);
  const time = $("visit").querySelector("span");
  if (time.textContent !== text) time.textContent = text;
}

/** Shows the hints from this one on, one after the other, and then closes. */
function showHint(index) {
  clearTimeout(hintTimer);
  const text = HINTS[index];
  if (text) {
    setText($("hint-text"), text);
    hintTimer = setTimeout(showHint, HINT_MS, index + 1);
  }
  setOpen($("hint"), text != null);
}

function closeHint() {
  showHint(HINTS.length);
}

setInterval(renderCountdown, 250);
const observer = new ResizeObserver((entries) => entries.forEach(({ target }) => fit(target.parentElement)));
observer.observe($("content"));
observer.observe($("hint-text"));

listen("overlay", ({ payload: open }) => {
  setOpen($("bar"), open);
  if (!open) closeHint();
});

listen("started", () => {
  nextVisit = null;
  paused = stopping = false;
  show("Starting", "waiting");
  renderCountdown();
  showHint(0);
});

listen("bot", ({ payload: { type, data } }) => {
  if (type !== "stats") return;
  nextVisit = stopping || data.next_crate_visit == null ? null : Date.now() + data.next_crate_visit * 1000;
  // A last report can still arrive just after the player paused or stopped.
  if (!paused && !stopping) show(data.activity || "Running", data.language_pack_missing ? "limited" : data.task === "idle" ? "waiting" : "");
  renderCountdown();
});

listen("paused", ({ payload }) => {
  paused = payload;
  show(paused ? "Paused, F2 to continue" : "Continuing", paused ? "paused" : "waiting");
});

listen("stopping", () => {
  stopping = true;
  nextVisit = null;
  show("Stopping", "stopped");
  renderCountdown();
  closeHint();
});

listen("finished", ({ payload: { error } }) => {
  nextVisit = null;
  paused = false;
  show(error ? `Stopped: ${error}` : "Stopped", error ? "problem" : "stopped");
  renderCountdown();
  closeHint();
});
