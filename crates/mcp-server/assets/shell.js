// Shared frame for every page: header, rail, notices, footer and the four keys.
// Importing this module mounts the frame immediately, so page modules can rely
// on `railBody` and the notices. See docs/navigation.md.

const PAGES = [
  ["daily", "Daily", "/"],
  ["space", "Space", "/space"],
  ["time", "Time report", "/time-report"],
];
// Daily and Settings are one app served at two addresses; Reference notes
// belong to Space. The address decides which header item is current.
const search = new URLSearchParams(location.search);
const page =
  location.pathname === "/settings" ||
  (location.pathname === "/" &&
    ["settings", "dashboard"].includes(search.get("view")))
    ? "settings"
    : location.pathname === "/" && search.get("view") === "knowledge"
      ? "space"
      : document.body.dataset.page || "";
const keyHandlers = { note: null, search: null, step: null };
let linkHandler = null;
const notices = new Map();

const make = (tag, className = "", text = "") => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
};

// ---- Header ----

const header = make("header", "li-header");
const bar = make("div", "li-bar");
const menuButton = make("button", "li-menu", "☰");
menuButton.type = "button";
menuButton.setAttribute("aria-label", "Open navigation");
menuButton.setAttribute("aria-expanded", "false");
const brand = make("a", "li-brand", "Log Inbox");
brand.href = "/";
const nav = make("nav", "li-pages");
nav.setAttribute("aria-label", "Pages");
for (const [key, label, href] of PAGES) {
  const link = make("a", "", label);
  link.href = href;
  link.dataset.page = key;
  nav.append(link);
}
const lockPill = make("button", "li-lock", "Locked");
lockPill.type = "button";
lockPill.hidden = true;
lockPill.title = "Changes are locked";
const gear = make("a", "li-gear");
gear.href = "/settings";
gear.dataset.page = "settings";
gear.setAttribute("aria-label", "Settings");
const gearIcon = make("span", "li-gear-icon", "⚙");
gear.append(gearIcon);
gear.append(make("span", "li-gear-label", "Settings"));
bar.append(menuButton, brand, nav, lockPill, gear);
header.append(bar);

export function setActive(name) {
  for (const link of [...nav.children, gear]) {
    if (link.dataset.page === name) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
}
setActive(page);

// ---- Notices ----

const noticeBox = make("div");
noticeBox.id = "li-notices";
noticeBox.setAttribute("aria-live", "polite");

function signInForm(onSignedIn) {
  const form = make("form");
  const secret = make("input");
  secret.type = "password";
  secret.id = "owner-secret";
  secret.autocomplete = "current-password";
  secret.placeholder = "Owner secret";
  secret.setAttribute("aria-label", "Owner secret");
  secret.required = true;
  const remember = make("label", "li-remember");
  const check = make("input");
  check.type = "checkbox";
  check.id = "remember-login";
  remember.append(check, " Keep me signed in on this device for 30 days");
  const submit = make("button", "li-btn", "Sign in");
  submit.type = "submit";
  const error = make("p", "li-err");
  error.hidden = true;
  error.setAttribute("role", "alert");
  form.append(secret, remember, submit, error);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    submit.disabled = true;
    error.hidden = true;
    try {
      const response = await fetch("/api/v2/auth/login", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          owner_secret: secret.value,
          remember_me: check.checked,
        }),
      });
      const body = await response.json().catch(() => ({}));
      if (!response.ok) {
        const failure = new Error(body.error || "Request failed");
        failure.status = response.status;
        throw failure;
      }
      secret.value = "";
      check.checked = false;
      if (onSignedIn) await onSignedIn(body);
      else location.reload();
    } catch (failure) {
      error.textContent =
        failure.status === 401
          ? "That owner secret does not match. Use the dashboard owner secret; activity and model API keys cannot sign in."
          : failure.message || "Can't reach Log Inbox.";
      error.hidden = false;
      secret.focus();
    } finally {
      submit.disabled = false;
    }
  });
  return form;
}

function buildNotice(kind, options) {
  const box = make("div", "li-notice");
  box.dataset.notice = kind;
  box.setAttribute("role", "status");
  if (kind === "signedout") {
    box.classList.add("quiet");
    box.append(
      make("span", "", "You're signed out."),
      signInForm(options.onSignedIn),
      make("span", "li-ctx", "You stay on this page."),
    );
  } else if (kind === "offline") {
    const retry = make("button", "li-ghost", "Try again");
    retry.type = "button";
    retry.id = "li-retry";
    retry.addEventListener("click", () => options.onRetry?.());
    box.append(
      make(
        "span",
        "",
        "Can't reach Log Inbox. Nothing is lost; your typing is kept.",
      ),
      retry,
    );
  } else if (kind === "locked") {
    const unlock = make("button", "li-ghost", "Unlock");
    unlock.type = "button";
    unlock.id = "unlock";
    unlock.addEventListener("click", () => {
      const form = signInForm(options.onSignedIn);
      unlock.replaceWith(form);
      form.querySelector("input").focus();
    });
    box.append(
      make(
        "span",
        "",
        "Changes are locked. You can read everything; unlock to add notes or edit pages.",
      ),
      unlock,
    );
  } else if (kind === "loading") {
    box.classList.add("quiet");
    box.textContent = "Loading…";
  }
  return box;
}

// One notice per kind, same wording on every page.
export function showNotice(kind, options = {}) {
  hideNotice(kind);
  const box = buildNotice(kind, options);
  notices.set(kind, box);
  noticeBox.append(box);
  return box;
}

export function hideNotice(kind) {
  notices.get(kind)?.remove();
  notices.delete(kind);
}

export function setLocked(locked, options = {}) {
  lockPill.hidden = !locked;
  if (locked) {
    if (!notices.has("locked")) showNotice("locked", options);
  } else hideNotice("locked");
}
lockPill.addEventListener("click", () =>
  notices.get("locked")?.scrollIntoView(),
);

// ---- Frame: rail, content, footer ----

const content = document.querySelector("[data-shell-content]");
const railBody = document.querySelector("[data-shell-rail]") || make("div");
railBody.classList.add("li-ri");
const rail = make("nav", "li-rail");
rail.id = "li-rail";
rail.setAttribute(
  "aria-label",
  document.body.dataset.rail || "Page navigation",
);
rail.append(railBody);
const scrim = make("div", "li-scrim");
const app = make("div", "li-app");
content?.classList.add("li-content");
app.append(rail, scrim);
if (content) app.append(content);

export function setRailLabel(text) {
  rail.setAttribute("aria-label", text);
}

const narrowRail = matchMedia("(max-width: 959px)");
export function closeRail() {
  toggleRail(false);
}
function toggleRail(open) {
  open = open && narrowRail.matches;
  const returnFocus =
    !open && narrowRail.matches && rail.contains(document.activeElement);
  document.body.classList.toggle("li-rail-open", open);
  rail.inert = narrowRail.matches && !open;
  menuButton.setAttribute("aria-expanded", String(open));
  menuButton.setAttribute(
    "aria-label",
    open ? "Close navigation" : "Open navigation",
  );
  if (returnFocus) menuButton.focus();
}
narrowRail.addEventListener("change", closeRail);
closeRail();
menuButton.addEventListener("click", () =>
  toggleRail(!document.body.classList.contains("li-rail-open")),
);
scrim.addEventListener("click", closeRail);
rail.addEventListener("click", (event) => {
  if (event.target.closest("a[href], .it, button[data-close-rail]")) {
    if (!event.target.closest("input")) closeRail();
  }
});

const foot = make("footer", "li-foot");
const gloss = make("a", "", "What do these words mean?");
gloss.href = "/glossary";
const keysButton = make("button", "li-link", "Keys");
keysButton.type = "button";
keysButton.setAttribute("aria-haspopup", "true");
keysButton.setAttribute("aria-expanded", "false");
const lastDot = make("span", "li-dot stale");
lastDot.setAttribute("aria-hidden", "true");
const lastText = make("span", "li-last");
lastText.id = "li-last-report";
const lastWrap = make("span");
lastWrap.hidden = true;
lastWrap.style.display = "inline-flex";
lastWrap.style.gap = "6px";
lastWrap.style.alignItems = "center";
lastWrap.append(lastDot, lastText);
const pop = make("div", "li-pop");
pop.id = "li-keys";
pop.hidden = true;
pop.setAttribute("role", "region");
pop.setAttribute("aria-label", "Keys");
for (const [key, text] of [
  ["n", "Add a note (opens Daily)"],
  ["/", "Search or filter this page"],
  ["[", "Previous day or week"],
  ["]", "Next day or week"],
]) {
  const row = make("div");
  row.append(make("span", "kbd", key), ` ${text}`);
  pop.append(row);
}
foot.append(gloss, " · ", keysButton, " · ", lastWrap, pop);
keysButton.addEventListener("click", () => {
  pop.hidden = !pop.hidden;
  keysButton.setAttribute("aria-expanded", String(!pop.hidden));
});
document.addEventListener("click", (event) => {
  if (!pop.hidden && !foot.contains(event.target)) {
    pop.hidden = true;
    keysButton.setAttribute("aria-expanded", "false");
  }
});

document.body.classList.add("li");
document.body.prepend(header, noticeBox, app);
const firstScript = document.body.querySelector("script");
document.body.insertBefore(foot, firstScript);

// ---- Last agent report ----

let lastAt = null;
export function agoText(then, now = Date.now()) {
  const minutes = Math.max(1, Math.round((now - then) / 60000));
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 48) return `${hours} h ago`;
  return `${Math.round(hours / 24)} days ago`;
}
function paintLast() {
  if (!lastAt) return;
  lastWrap.hidden = false;
  lastText.textContent = `Last agent report ${agoText(lastAt)}`;
  lastDot.classList.toggle("stale", Date.now() - lastAt > 6 * 3600000);
}
export async function refreshLastReport() {
  try {
    const response = await fetch("/api/v2/activity/latest");
    if (!response.ok) return;
    const body = await response.json();
    if (body.latest_received_at) {
      lastAt = Date.parse(body.latest_received_at);
      paintLast();
    } else {
      lastWrap.hidden = false;
      lastDot.classList.add("stale");
      lastText.textContent = "No agent reports yet";
    }
  } catch {
    // the footer simply leaves the time out
  }
}
setInterval(paintLast, 60000);
void refreshLastReport();

// ---- Links and keys ----

// A page may take over header links (for example Daily and Settings share one
// app, so moving between them keeps unsaved edits and uses pushState).
export function interceptLinks(handler) {
  linkHandler = handler;
}
header.addEventListener("click", (event) => {
  const link = event.target.closest("a[href]");
  if (
    !link ||
    !linkHandler ||
    event.button !== 0 ||
    event.ctrlKey ||
    event.metaKey ||
    event.shiftKey ||
    event.altKey
  )
    return;
  if (linkHandler(new URL(link.href, location.href), event)) {
    event.preventDefault();
    closeRail();
  }
});

export function registerKeys(handlers) {
  Object.assign(keyHandlers, handlers);
}

// A dialog is open when a native dialog is, or a role=dialog box is actually
// shown (hidden ancestors, such as a closed overlay, do not count).
const dialogOpen = () =>
  Boolean(document.querySelector("dialog[open]")) ||
  [...document.querySelectorAll("[role=dialog], [aria-modal=true]")].some(
    (box) => box.getClientRects().length > 0,
  );

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    closeRail();
    pop.hidden = true;
  }
  if (event.ctrlKey || event.metaKey || event.altKey || event.defaultPrevented)
    return;
  const target = event.target;
  if (
    /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName) ||
    target.isContentEditable ||
    dialogOpen()
  )
    return;
  if (event.key === "n") {
    event.preventDefault();
    if (keyHandlers.note) keyHandlers.note();
    else location.assign("/?focus=note");
  } else if (event.key === "/") {
    if (!keyHandlers.search) return;
    event.preventDefault();
    toggleRailIfNarrow();
    keyHandlers.search();
  } else if (event.key === "[" || event.key === "]") {
    if (!keyHandlers.step) return;
    event.preventDefault();
    keyHandlers.step(event.key === "[" ? -1 : 1);
  }
});

function toggleRailIfNarrow() {
  if (matchMedia("(max-width: 959px)").matches) toggleRail(true);
}

export { railBody, page, make };
