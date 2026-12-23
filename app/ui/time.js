// Used by both windows.

/** 154 -> "2:34" */
function countdown(seconds) {
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** The time left until `moment` (in milliseconds, like Date.now()), or "Now". */
function timeUntil(moment) {
  const seconds = Math.ceil((moment - Date.now()) / 1000);
  return seconds > 0 ? countdown(seconds) : "Now";
}
