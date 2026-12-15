// Space: the notes and agent modules of every product, as one tree. Written
// and imported pages are shown normally; pages that only grew from agent
// activity wait under "From agents". Tidy-ups (rename, move, merge, fold) are
// undoable and never rewrite the events themselves.

import {
  showNotice,
  hideNotice,
  setLocked,
  registerKeys,
  closeRail,
} from "./shell.js";

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const esc = (s) =>
  String(s).replace(
    /[&<>"]/g,
    (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c],
  );
const unesc = (s) =>
  s
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&amp;/g, "&");
const f1 = (n) => n.toFixed(1);
const slug = (s) =>
  String(s)
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");
const norm = (s) => String(s).trim().replace(/\s+/g, " ").toLowerCase();

let csrf = null;
let N = []; // adapted nodes
let sugg = []; // "to tidy" suggestions
let open = new Set();
let sel = null;
let foc = null;
let q = "";
let view = "page"; // page | tidy | removed
let gone = []; // pages hidden and not yet restored
let prevSpace = null; // the snapshot kept before the last rebuild
let confirmSnap = false;
let rebuilt = null; // { events } until the owner moves on
let rm = null; // the remove dialog in progress
let older = new Set();
let fresh = new Set();
let renaming = null;
let menuFor = null;
let importInfo = { vault_connected: false, has_run: false };
let detail = null; // { key, ... } for the selected page
let ed = null; // the editor in progress
let pk = null; // the destination picker
const acs = { i: 0, items: [], start: 0 };
let loaded = false;
let toastTimer = 0;
let lastSavedOpen = "";

// ---- Fetch, auth and failures (same patterns as the time report) ----

async function api(path, options = {}) {
  const headers = { "Content-Type": "application/json" };
  if (options.method && options.method !== "GET" && csrf)
    headers["X-CSRF-Token"] = csrf;
  let response;
  try {
    response = await fetch(path, { ...options, headers });
  } catch {
    const error = new Error("Log Inbox could not be reached");
    error.status = 0;
    throw error;
  }
  const body = await response.json().catch(() => ({}));
  if (!response.ok) {
    const error = new Error(
      body.error || `Request failed (${response.status})`,
    );
    error.status = response.status;
    throw error;
  }
  return body;
}

function showError(message) {
  const box = $("#sp-error");
  box.textContent = message || "";
  box.hidden = !message;
}

function signedOut() {
  showNotice("signedout", { onSignedIn: () => boot() });
  $("#layout").hidden = true;
  setLocked(false);
  $("#sp-status").textContent = "";
}

// Turns a failed request into the right notice. Returns the plain message.
function fail(error) {
  if (error.status === 401) {
    signedOut();
    return "";
  }
  let message = error.message;
  if (error.status === 403)
    message = "Changes are locked. Unlock above, then try again.";
  else if (error.status === 0) {
    showNotice("offline", { onRetry: () => void boot() });
    message = "";
  }
  showError(message);
  return message;
}

// ---- Nodes ----

const typeOf = (n) =>
  n.kind === "group" ? "group" : n.kind === "product" ? "product" : "note";

function adapt(list) {
  const ids = new Set(list.map((n) => String(n.id)));
  return list.map((n) => {
    const p = n.parent_id == null ? null : String(n.parent_id);
    const agent =
      n.origin === "agent" && n.kind === "feature" && p != null && ids.has(p);
    return {
      id: String(n.id),
      raw: n.id,
      p: p != null && ids.has(p) ? p : null,
      name: n.name,
      kind: n.kind,
      origin: n.origin,
      agent,
      type: agent ? "agent" : typeOf(n),
      old: Boolean(n.old),
      hasBody: Boolean(n.has_body),
      aliases: n.aliases || [],
      h: (n.minutes_this_week || 0) / 60,
      last: n.last_activity || "",
      reports: n.reports || 0,
    };
  });
}

const byNameSort = (a, b) =>
  a.name.localeCompare(b.name, undefined, {
    numeric: true,
    sensitivity: "base",
  });
const get = (id) => {
  if (!id) return null;
  if (id.startsWith("fa:"))
    return { id, name: "From agents", type: "fa", p: id.slice(3), kind: "fa" };
  return N.find((n) => n.id === id) || null;
};
const kids = (id) => N.filter((n) => n.p === id && !n.agent).sort(byNameSort);
const ags = (id) => N.filter((n) => n.p === id && n.agent).sort(byNameSort);
const desc = (id) =>
  N.filter((n) => n.p === id).flatMap((n) => [n, ...desc(n.id)]);
const byName = (t) => {
  const k = norm(t);
  return (
    N.find((n) => n.kind !== "group" && norm(n.name) === k) ||
    N.find((n) => n.kind !== "group" && n.aliases.includes(k))
  );
};
const path = (n) => {
  const a = [];
  for (let x = n, i = 0; x && i < 64; x = get(x.p), i++) a.unshift(x);
  return a;
};
const hasCurated = () => N.some((n) => n.origin !== "agent");
const tidyFor = (id) => sugg.find((t) => t.src === id);
const tidyList = () =>
  sugg.filter((t) => get(t.src) && get(t.dst) && t.src !== t.dst);

function fmtDate(iso) {
  if (!iso) return "";
  const d = new Date(`${iso}T12:00:00`);
  const days = Math.round(
    (new Date().setHours(12, 0, 0, 0) - d.getTime()) / 86400000,
  );
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  return d.toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

// ---- Safe Markdown: escape first, then add only the tags we allow ----

function md(src) {
  // Not protocol-relative ("//host" and "/\\host" leave the site).
  const ok = (u) => /^(https?:\/\/|#|\/(?![/\\])|mailto:)/i.test(u);
  const inl = (s) => {
    // Link tags are set aside while emphasis runs, so "*" or "_" inside a URL
    // cannot break the attribute.
    const tags = [];
    const hold = (tag) => `\u0001${tags.push(tag) - 1}\u0002`;
    return esc(s.replace(/[\u0001\u0002]/g, ""))
      .replace(/\[\[(.+?)\]\]/g, (m, t) => {
        const [target, label] = unesc(t).split("|");
        const x = byName(target.split("#")[0]);
        const shown = esc(label || target);
        return x
          ? `${hold(`<a href="#" data-go="${x.id}">`)}${shown}</a>`
          : shown;
      })
      .replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (m, t, u) =>
        ok(u.replace(/&amp;/g, "&"))
          ? `${hold(`<a href="${u}" target="_blank" rel="noopener noreferrer">`)}${t}</a>`
          : t,
      )
      .replace(/\*\*(.+?)\*\*/g, "<b>$1</b>")
      .replace(/(^|[^*])\*([^*\s][^*]*)\*/g, "$1<i>$2</i>")
      .replace(/\u0001(\d+)\u0002/g, (m, n) => tags[+n]);
  };
  const il = (s) =>
    s
      .split(/(`[^`]+`)/)
      .map((p, i) => (i % 2 ? `<code>${esc(p.slice(1, -1))}</code>` : inl(p)))
      .join("");
  const ls = src.split("\n");
  let o = "";
  let i = 0;
  const blk = /^(#{1,3} |- |\||```)/;
  while (i < ls.length) {
    const l = ls[i];
    let m;
    if (!l.trim()) i++;
    else if (l.startsWith("```")) {
      const c = [];
      i++;
      while (i < ls.length && !ls[i].startsWith("```")) c.push(ls[i++]);
      i++;
      o += `<pre><code>${esc(c.join("\n"))}</code></pre>`;
    } else if ((m = /^(#{1,3}) (.*)/.exec(l))) {
      o += `<h${m[1].length + 1}>${il(m[2])}</h${m[1].length + 1}>`;
      i++;
    } else if (l.startsWith("- ")) {
      o += "<ul>";
      while (i < ls.length && ls[i].startsWith("- ")) {
        const t = /^- \[( |x)\] (.*)/i.exec(ls[i]);
        o += t
          ? `<li class="task"><input type="checkbox" disabled ${t[1] !== " " ? "checked" : ""} aria-label="${esc(t[2])}">${il(t[2])}</li>`
          : `<li>${il(ls[i].slice(2))}</li>`;
        i++;
      }
      o += "</ul>";
    } else if (l.startsWith("|")) {
      const r = [];
      while (i < ls.length && ls[i].startsWith("|")) r.push(ls[i++]);
      const c = (x) =>
        x
          .replace(/^\||\|$/g, "")
          .split("|")
          .map((s) => s.trim());
      if (r.length < 2) o += `<p>${il(r[0])}</p>`;
      else
        o +=
          "<table><thead><tr>" +
          c(r[0])
            .map((x) => `<th>${il(x)}</th>`)
            .join("") +
          "</tr></thead><tbody>" +
          r
            .slice(2)
            .map(
              (x) =>
                "<tr>" +
                c(x)
                  .map((y) => `<td>${il(y)}</td>`)
                  .join("") +
                "</tr>",
            )
            .join("") +
          "</tbody></table>";
    } else {
      const p = [];
      while (i < ls.length && ls[i].trim() && !blk.test(ls[i])) p.push(ls[i++]);
      o += `<p>${il(p.join(" "))}</p>`;
    }
  }
  return o;
}

// ---- Tree ----

function rows() {
  const f = q.trim().toLowerCase();
  const out = [];
  let mt = null;
  let anc = null;
  if (f) {
    mt = new Set();
    anc = new Set();
    N.forEach((n) => {
      if (n.name.toLowerCase().includes(f)) {
        mt.add(n.id);
        if (n.agent) anc.add(`fa:${n.p}`);
        for (let p = n.p, i = 0; p && i < 64; i++) {
          anc.add(p);
          p = (get(p) || {}).p;
        }
      }
    });
  }
  const walk = (pid, lv) => {
    for (const n of kids(pid)) {
      if (f && !mt.has(n.id) && !anc.has(n.id)) continue;
      const has = N.some((x) => x.p === n.id);
      const o = f ? anc.has(n.id) : open.has(n.id);
      out.push({ id: n.id, n, lv, exp: has ? o : null });
      if (o && has) walk(n.id, lv + 1);
    }
    const a = ags(pid);
    if (!pid || !a.length || (f && !anc.has(`fa:${pid}`))) return;
    const o = f ? true : open.has(`fa:${pid}`);
    out.push({
      id: `fa:${pid}`,
      lv,
      fa: 1,
      n: get(`fa:${pid}`),
      cnt: a.length,
      exp: o,
    });
    if (!o) return;
    const list = f
      ? a.filter((n) => mt.has(n.id))
      : a.filter((n) => !n.old || older.has(pid));
    list.forEach((n) => out.push({ id: n.id, n, lv: lv + 1, exp: null }));
    const oc = a.filter((n) => n.old).length;
    if (!f && oc && !older.has(pid))
      out.push({ id: `more:${pid}`, lv: lv + 1, more: oc, exp: null });
  };
  N.filter((n) => !n.p)
    .sort((a, b) =>
      (a.kind === "group") !== (b.kind === "group")
        ? a.kind === "group"
          ? -1
          : 1
        : byNameSort(a, b),
    )
    .forEach((n) => {
      const has = N.some((x) => x.p === n.id);
      const o = f ? anc.has(n.id) : open.has(n.id);
      if (f && !mt.has(n.id) && !anc.has(n.id)) return;
      out.push({ id: n.id, n, lv: 0, exp: has ? o : null });
      if (o && has) walk(n.id, 1);
    });
  out.mt = mt;
  return out;
}

const CH =
  '<span class="chev" aria-hidden="true"><svg viewBox="0 0 10 10" width="10" height="10"><path d="M3 1.5 7 5 3 8.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg></span>';

function hl(s) {
  const f = q.trim();
  if (!f) return esc(s);
  const i = s.toLowerCase().indexOf(f.toLowerCase());
  return i < 0
    ? esc(s)
    : `${esc(s.slice(0, i))}<mark>${esc(s.slice(i, i + f.length))}</mark>${esc(s.slice(i + f.length))}`;
}

function saveOpen() {
  const now = JSON.stringify([...open].sort());
  if (now === lastSavedOpen) return;
  lastSavedOpen = now;
  try {
    localStorage.setItem("space.expanded", now);
  } catch {
    // remembering is a nicety
  }
}

function renderTree(focus) {
  const R = rows();
  window._R = R;
  const el = $("#tree");
  if (!R.some((r) => r.id === foc))
    foc = (R.find((r) => r.id === sel) || R[0] || {}).id;
  el.innerHTML = R.map((r) => {
    const g = '<i class="g"></i>'.repeat(r.lv);
    const n = r.n;
    const nm = r.fa
      ? `From agents (${r.cnt})`
      : r.more
        ? `Show ${r.more} older`
        : n.name;
    const type = r.fa ? "fa" : r.more ? "more" : n.type;
    const a = `role="treeitem" id="t-${r.id}" data-id="${r.id}" aria-level="${r.lv + 1}" ${r.exp !== null ? `aria-expanded="${r.exp}"` : ""} aria-selected="${r.id === sel}" tabindex="${r.id === foc ? 0 : -1}"`;
    const label =
      renaming === r.id
        ? `<input class="ren" value="${esc(n.name)}" aria-label="Rename ${esc(n.name)}">`
        : `<span class="lbl">${r.fa || r.more ? esc(nm) : hl(nm)}</span>`;
    const tag =
      R.mt && n && n.agent ? '<span class="tag">from agents</span>' : "";
    const dot =
      n && n.type === "product" && fresh.has(n.id)
        ? '<i class="dot" title="Something new inside"></i>'
        : "";
    const more =
      r.fa || r.more
        ? ""
        : `<button class="more" tabindex="-1" aria-label="More actions for ${esc(n.name)}" aria-haspopup="menu">⋯</button>`;
    return `<li class="row t-${type}${menuFor === r.id ? " mo" : ""}" ${a} title="${esc(nm)}">${g}${r.exp !== null || r.more ? CH : '<span class="chev"></span>'}${label}${tag}${dot}${more}</li>`;
  }).join("");
  const parts = [];
  if (importInfo.vault_connected)
    parts.push(
      '<a href="#" class="it" data-act="import"><i class="ic">↥</i>Import pages</a>',
    );
  else if (!hasCurated())
    parts.push('<p class="rnote">Markdown sync is off.</p>');
  const goneCount = gone.length + (prevSpace ? 1 : 0);
  parts.push(
    `<a href="#" class="it${view === "removed" ? " sel" : ""}" data-act="gone"><i class="ic">↺</i>Recently removed${goneCount ? `<span class="n">${goneCount}</span>` : ""}</a>`,
  );
  parts.push(
    '<a href="/?view=knowledge" class="it" id="refnotes"><i class="ic">◫</i>Reference notes (older)</a>',
  );
  parts.push(
    '<a href="#" class="it q" data-act="startover"><i class="ic">⟲</i>Start over…</a>',
  );
  $("#treefoot").innerHTML = parts.join("");
  if (!R.length)
    el.innerHTML = `<li class="treeempty" role="none">${N.length ? "No matches" : "Nothing yet"}</li>`;
  const t = tidyList().length;
  const tl = $("#tidyLink");
  tl.hidden = !t;
  tl.innerHTML = `<i class="ic">✓</i>Tidy<span class="bdg">${t}</span>`;
  tl.classList.toggle("sel", view === "tidy");
  tl.setAttribute("aria-current", String(view === "tidy"));
  $("#q").disabled = !N.length;
  saveOpen();
  if (renaming) {
    const i = $(".ren");
    if (i) {
      i.focus();
      i.select();
    }
  } else if (focus) {
    const li = document.getElementById(`t-${foc}`);
    if (li) li.focus();
  }
  const s = document.getElementById(`t-${sel}`);
  if (s && focus !== false) s.scrollIntoView({ block: "nearest" });
}

function renderAll(focus) {
  renderTree(focus);
  renderPage();
}

// ---- Page ----

const browseBtn = "";

function headRow(n, fa, ctx = "") {
  const ready = !fa && n.kind !== "group" && detail && detail.key === sel;
  const edit = ready
    ? '<button class="li-btn" data-act="edit" title="Edit page (e)">✎ Edit page</button>'
    : "";
  const more =
    !fa && detail && detail.key === sel
      ? '<button class="li-ghost li-more" data-act="pagemenu" aria-label="More actions" aria-haspopup="menu">⋯</button>'
      : "";
  return `<div class="hrow li-ph"><div class="grow"><h1>${esc(n.name)}</h1>${ctx}</div><span class="li-pa">${edit}${more}</span></div>`;
}

function crumbsFor(n, fa) {
  const link = (x) => `<a href="#" data-go="${x.id}">${esc(x.name)}</a>`;
  if (fa) return [...path(get(n.p)).map(link), link(n)];
  const pth = path(n);
  if (n.agent)
    return [
      ...pth.slice(0, -1).map(link),
      `<a href="#" data-go="fa:${n.p}">From agents</a>`,
    ];
  return pth.slice(0, -1).map(link);
}

function renderPage() {
  const c = $("#content");
  if (ed && ed.id === sel && $("#edta")) return; // never clobber the editor
  if (view === "tidy") {
    const T = tidyList();
    c.innerHTML = `<div class="pg">${browseBtn}<h1>To tidy</h1><p class="meta">Suggestions only. Nothing changes until you choose.</p><div class="sec" style="margin-top:18px">${
      T.length
        ? T.map((t) => {
            const s = get(t.src);
            const d = get(t.dst);
            return `<div class="trow"><span>${
              t.kind === "merge"
                ? `‘${esc(s.name)}’ looks like ${esc(d.name)}.`
                : `‘${esc(s.name)}’ looks like it belongs under ${esc(d.name)}.`
            }</span><span class="b"><button class="primary" data-act="tidy" data-id="${t.src}:${t.dst}">${t.kind === "merge" ? "Merge" : "Move"}</button><button data-act="no" data-id="${t.src}:${t.dst}">Not the same</button></span></div>`;
          }).join("")
        : '<p class="empty">Everything is tidy.</p>'
    }</div></div>`;
    return;
  }
  if (view === "removed") {
    c.innerHTML = `<div class="pg">${browseBtn}<h1>Recently removed</h1><p class="meta">Nothing here is deleted. Restore a page to bring it back.</p><div class="sec" style="margin-top:18px">${
      prevSpace
        ? `<div class="trow" data-snapshot="${prevSpace.id}"><span><b>Previous Space</b><span class="meta"> · before the rebuild on ${esc(fmtStamp(prevSpace.created_at))} · ${prevSpace.pages_rebuilt + prevSpace.written_pages} pages · kept until ${esc(fmtStamp(prevSpace.expires_at))}</span></span>${
            confirmSnap
              ? `<span class="b" role="group" aria-label="Confirm restore"><span class="meta">Space goes back to how it was before the rebuild. Text you wrote since is kept; merges or renames made since are undone.</span><button class="primary" data-act="restoresnapgo" data-id="${prevSpace.id}">Restore</button><button data-act="restoresnapno">Cancel</button></span>`
              : `<span class="b"><button class="primary" data-act="restoresnap" data-id="${prevSpace.id}">Restore previous Space</button></span>`
          }</div>`
        : ""
    }${
      gone.length
        ? gone
            .map(
              (r) =>
                `<div class="trow"><span>‘${esc(r.name)}’${r.pages > 1 ? ` and ${r.pages - 1} inside` : ""}${r.has_text ? '<span class="meta"> · text kept</span>' : ""}</span><span class="b"><button data-act="restore" data-id="${r.tidy_id}">Restore</button></span></div>`,
            )
            .join("")
        : prevSpace
          ? ""
          : '<p class="empty">Nothing removed.</p>'
    }</div></div>`;
    return;
  }
  const n = get(sel);
  if (!n) {
    c.innerHTML = `<div class="pg"><p class="empty">${
      loaded && !hasCurated() && N.length
        ? "Pick anything and write what it is. Agents keep adding recent work."
        : "Pick a page from the list."
    }</p></div>`;
    return;
  }
  const fa = n.type === "fa";
  const crumbs = crumbsFor(n, fa);
  const d = detail && detail.key === sel ? detail : null;
  const ks = fa ? ags(n.p) : kids(n.id);
  const t = tidyFor(n.id);
  const dst = t && get(t.dst);
  const tn =
    t && dst && !fa
      ? `<div class="tidynote"><span>${
          t.kind === "merge"
            ? `Looks like ${esc(dst.name)}.`
            : `Looks like it belongs under ${esc(dst.name)}.`
        }</span>${
          t.kind === "merge"
            ? `<button data-act="tidy" data-id="${t.src}:${t.dst}">Merge into ${esc(dst.name)}</button>`
            : `<button data-act="movepick" data-id="${n.id}">Move to…</button>`
        }</div>`
      : "";
  const tot = d ? d.minutes / 60 : 0;
  const product = path(fa ? get(n.p) : n).find((x) => x.kind === "product");
  const lastDay = d && d.recent[0] && d.recent[0].date;
  const links = [];
  if (tot > 0)
    links.push(
      `<a href="/time-report${product ? `?space=${encodeURIComponent(slug(product.name))}` : ""}">On your time report</a>`,
    );
  if (lastDay) links.push(`<a href="/?date=${lastDay}">See the day</a>`);
  const ctxParts = !d
    ? []
    : fa
      ? [
          `${ks.length} sources that agents reported on, not yet written up as pages`,
        ]
      : [
          d.updatedAt
            ? `Updated ${esc(fmtDate(String(d.updatedAt).slice(0, 10)))}`
            : "",
          n.agent ? "from agents" : "",
          ...d.repos.map(esc),
        ].filter(Boolean);
  const ctx = d
    ? `<p class="li-ctx">${[...ctxParts, ...links].join(" · ")}</p>`
    : "";
  const head = `<nav class="crumb" aria-label="Breadcrumb">${crumbs.join("<i>›</i>")}</nav>${headRow(n, fa, ctx)}${rebuilt ? `<p class="note2" role="status">Space rebuilt from ${rebuilt.events.toLocaleString("en")} events. Pages you wrote are unchanged.</p>` : ""}${tn}`;
  if (!d) {
    c.innerHTML = `<div class="pg">${head}<p class="empty">Loading…</p></div>`;
    return;
  }
  if (fa) {
    c.innerHTML = `<div class="pg wide">${head}${agentListHtml(ks)}</div>`;
    paintAgents(ks);
    return;
  }
  const R = d.recent;
  const lf = d.linked.filter((x) => get(String(x.id)));
  const empty = !d.body && !R.length && !ks.length && !lf.length && !tot;
  const origin = n.agent
    ? "From agents"
    : n.origin === "agent"
      ? "Agent reports"
      : n.hasBody
        ? "Written"
        : "Imported";
  const side = `<aside class="li-col-side" aria-label="About this page">${
    lf.length
      ? `<section class="sec sidebox"><h2>Linked from</h2>${lf.map((x) => `<a class="bl" href="#" data-go="${x.id}">${esc(x.name)}</a>`).join("")}</section>`
      : ""
  }<section class="sec sidebox"><h2>Details</h2><dl class="dl"><dt>Origin</dt><dd>${esc(origin)}</dd>${d.updatedAt ? `<dt>Updated</dt><dd>${esc(fmtDate(String(d.updatedAt).slice(0, 10)))}</dd>` : ""}<dt>This week</dt><dd>${tot > 0 ? `${f1(tot)} h${ks.length ? ", including everything inside" : ""}` : "No time yet"}</dd>${d.repos.length ? `<dt>Repos</dt><dd>${d.repos.map(esc).join(", ")}</dd>` : ""}</dl></section></aside>`;
  c.innerHTML = `<div class="pg wide">${head}<div class="li-cols"><div class="li-col-main">
 ${d.body ? `<div class="prose">${md(d.body)}</div>` : ""}
 ${empty ? '<p class="empty">Nothing here yet. Edit this page or wait for agent reports.</p>' : ""}
 ${R.length ? `<section class="sec"><h2>Recent work</h2>${R.map((r) => `<div class="rw"><span class="d">${esc(fmtDate(r.date))}</span><span>${esc(r.outcome)}</span><span class="r">${esc(r.repo || "")}</span></div>`).join("")}</section>` : ""}
 ${
   ks.length
     ? `<section class="sec"><h2>Pages inside</h2><div class="grid">${ks
         .map((k) => {
           const kc = kids(k.id).length;
           return `<a class="card" href="#" data-go="${k.id}"><b>${esc(k.name)}</b>${kc ? `<small>${kc} pages</small>` : ""}</a>`;
         })
         .join("")}</div></section>`
     : ""
 }</div>${side}</div></div>`;
}

// "From agents": every source agents reported on, as a searchable list.
let agentSearch = "";
let agentSort = "active";
function agentListHtml(ks) {
  return `<div class="tools"><input class="rsq" id="faq" type="search" placeholder="Search sources" aria-label="Search sources" value="${esc(agentSearch)}"><span class="li-seg" role="group" aria-label="Sort by">${[
    ["active", "Last active"],
    ["name", "Name"],
    ["reports", "Reports"],
  ]
    .map(
      ([k, label]) =>
        `<button type="button" data-sort="${k}" aria-pressed="${agentSort === k}">${label}</button>`,
    )
    .join(
      "",
    )}</span></div><div class="sec lrows" id="fa-list" role="table" aria-label="Agent sources"></div>`;
}
function paintAgents(ks) {
  const box = $("#fa-list");
  if (!box) return;
  const f = norm(agentSearch);
  const list = ks.filter((k) => !f || norm(k.name).includes(f));
  if (agentSort === "name") list.sort(byNameSort);
  else if (agentSort === "reports")
    list.sort((a, b) => b.reports - a.reports || byNameSort(a, b));
  else list.sort((a, b) => b.last.localeCompare(a.last) || byNameSort(a, b));
  box.innerHTML = list.length
    ? `<div class="lrow h" role="row"><span role="columnheader">Name</span><span role="columnheader">Last active</span><span role="columnheader">Reports</span></div>${list
        .map(
          (k) =>
            `<div class="lrow" role="row"><span role="cell"><a href="#" data-go="${k.id}">${esc(k.name)}</a></span><span role="cell">${k.last ? esc(fmtDate(k.last)) : "–"}</span><span role="cell">${k.reports || "–"}</span></div>`,
        )
        .join("")}`
    : '<p class="empty">No sources match.</p>';
}

async function loadDetail() {
  const key = sel;
  const n = get(key);
  if (!n) {
    detail = null;
    return renderPage();
  }
  const fa = n.type === "fa";
  const url = fa
    ? `/api/v2/space/${n.p}?scope=agents`
    : `/api/v2/space/${n.id}`;
  try {
    const d = await api(url);
    if (sel !== key) return;
    detail = {
      key,
      body: d.node.body_md || "",
      updatedAt: d.node.updated_at,
      repos: d.repos || [],
      recent: d.recent || [],
      linked: d.linked_from || [],
      minutes: d.minutes_this_week || 0,
      hasHistory: Boolean(d.has_history),
    };
  } catch (error) {
    if (sel !== key) return;
    if (error.status === 404) {
      sel = null;
      detail = null;
      renderAll();
      return;
    }
    fail(error);
    return;
  }
  if (ed && ed.id === key) return;
  renderPage();
}

// ---- Editor ----

const TB = [
  ["h", "H", "Heading"],
  ["b", "B", "Bold (Ctrl+B)"],
  ["i", "I", "Italic (Ctrl+I)"],
  ["ul", "List", "Bullet list"],
  ["task", "Task", "Checklist"],
  ["link", "Link", "Link"],
  ["wiki", "[[ ]]", "Link to a Space page"],
  ["code", "Code", "Code"],
  ["table", "Table", "Table"],
];

function editorHtml(n) {
  if (!ed.tab) ed.tab = window.innerWidth >= 1000 ? "split" : "write";
  const T = [
    ["write", "Write"],
    ["split", "Split", "wideonly"],
    ["preview", "Preview"],
  ];
  return `<div class="ed ${ed.tab}"><div class="edbar" role="toolbar" aria-label="Markdown formatting">${TB.map((t) => `<button data-fmt="${t[0]}" title="${t[2]}" aria-label="${t[2]}">${t[1]}</button>`).join("")}<span class="sp"></span><span class="seg" role="group" aria-label="View">${T.map((t) => `<button class="${t[2] || ""}" data-tab="${t[0]}" aria-pressed="${ed.tab === t[0]}">${t[1]}</button>`).join("")}</span></div>
<div class="edcols"><div class="edw"><textarea id="edta" aria-label="Note body in Markdown" spellcheck="false" placeholder="Write what this is, in Markdown. Type [[ to link another page.">${esc(ed.text)}</textarea><ul id="ac" role="listbox" aria-label="Pages" hidden></ul></div><div class="prose edprev" id="edpv" aria-label="Preview"></div></div>
<div class="edfoot"><span id="edst" role="status">${esc(ed.status)}</span>${n.agent && !ed.convertTidy ? "<span>Becomes a written page when you finish.</span>" : ""}<span class="sp"></span><a href="#" data-act="hist" id="histlink" style="color:var(--green)"${detail.hasHistory || ed.saved ? "" : " hidden"}>History</a><button class="primary" data-act="done">Done</button></div><div id="hist"></div></div>`;
}

function setStatus(text, isError, choices) {
  if (!ed) return;
  ed.status = text;
  const st = $("#edst");
  if (!st) return;
  st.textContent = text;
  st.className = isError ? "edst-err" : "";
  if (choices) {
    for (const [label, act] of [
      ["Keep mine", "keepmine"],
      ["Load theirs", "loadtheirs"],
    ]) {
      const b = document.createElement("button");
      b.textContent = label;
      b.dataset.act = act;
      st.append(" ", b);
    }
  }
}

function pv() {
  const p = $("#edpv");
  if (!p) return;
  p.innerHTML =
    ed.text && ed.text.trim()
      ? md(ed.text)
      : '<p class="empty" style="margin-top:0">Nothing to preview yet.</p>';
}

function startEdit(id) {
  const n = get(id);
  if (!n || n.kind === "group" || !detail || detail.key !== id) return;
  ed = {
    id,
    text: detail.body,
    start: detail.body,
    base: detail.updatedAt,
    tab: null,
    status: "Saved",
    t: 0,
    dirty: false,
    saving: null,
    conflict: false,
    convertTidy: null,
    saved: false,
  };
  view = "page";
  const c = $("#content");
  const crumbs = crumbsFor(n, false);
  const meta = [...detail.repos, n.agent ? "from agents" : ""]
    .filter(Boolean)
    .join(" · ");
  c.innerHTML = `<div class="pg wide">${browseBtn}<nav class="crumb" aria-label="Breadcrumb">${crumbs.join("<i>›</i>")}</nav><div class="hrow"><h1>${esc(n.name)}</h1></div>${meta ? `<p class="meta">${esc(meta)}</p>` : ""}${editorHtml(n)}</div>`;
  bindEd();
}

function bindEd() {
  const ta = $("#edta");
  pv();
  ta.oninput = () => {
    ed.text = ta.value;
    pv();
    ed.dirty = true;
    setStatus("Saving…");
    clearTimeout(ed.t);
    ed.t = setTimeout(() => void flush(ed), 800);
    acUpdate();
  };
  ta.onkeydown = (e) => {
    const ul = $("#ac");
    if (!ul.hidden && acs.items.length) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        acs.i =
          (acs.i + (e.key === "ArrowDown" ? 1 : acs.items.length - 1)) %
          acs.items.length;
        acRender();
        e.preventDefault();
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        acPick(acs.i);
        return;
      }
    }
    if (e.key === "Escape") {
      e.preventDefault();
      if (!ul.hidden) ul.hidden = true;
      else void done();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && (e.key === "b" || e.key === "i")) {
      e.preventDefault();
      fmtMd(e.key);
    }
  };
  ta.onblur = () =>
    setTimeout(() => {
      const u = $("#ac");
      if (u && document.activeElement !== ta) u.hidden = true;
    }, 120);
  ta.focus();
}

// One save at a time. Typing during a save queues one more afterwards.
async function flush(e) {
  if (!e || e.conflict) return;
  if (e.saving) return e.saving;
  if (!e.dirty) return;
  clearTimeout(e.t);
  e.saving = (async () => {
    while (e.dirty && !e.conflict) {
      const text = e.text;
      e.dirty = false;
      try {
        const r = await api(`/api/v2/space/${e.id}/body`, {
          method: "PUT",
          body: JSON.stringify({ body_md: text, base_updated_at: e.base }),
          keepalive: text.length < 20000,
        });
        e.base = r.updated_at;
        e.saved = true;
        if (r.converted && !e.convertTidy) e.convertTidy = r.tidy_id;
        if (detail && detail.key === String(e.id)) {
          detail.body = text;
          detail.updatedAt = r.updated_at;
        }
        if (ed === e && !e.dirty) setStatus("Saved");
        if (ed === e) {
          const h = $("#histlink");
          if (h) h.hidden = false;
        }
      } catch (error) {
        e.dirty = true;
        if (error.status === 409) {
          if (await settleConflict(e, text, error)) continue;
          break;
        } else if (error.status === 403)
          setStatus("Changes are locked. Unlock above, then try again.", true);
        else if (error.status === 401) {
          signedOut();
          setStatus("You are signed out. Your text is still here.", true);
        } else if (error.status === 0) {
          showNotice("offline", { onRetry: () => void boot() });
          setStatus("Not saved. Your text is still here.", true);
        } else setStatus(error.message, true);
        break;
      }
    }
  })().finally(() => {
    e.saving = null;
  });
  return e.saving;
}

// A 409 on save can be a lost response: the save landed but the answer never
// came back. Look at the page before calling it a conflict.
async function settleConflict(e, text, error) {
  let theirs;
  try {
    theirs = (await api(`/api/v2/space/${e.id}`)).node;
  } catch {
    setStatus("Not saved. Log Inbox could not be reached.", true);
    return false;
  }
  if (
    (theirs.body_md || "") === text &&
    (e.adopted = (e.adopted || 0) + 1) < 3
  ) {
    // Same text on the server: only our stamp was behind. Carry on.
    e.base = theirs.updated_at;
    e.dirty = e.text !== text;
    if (detail && detail.key === String(e.id)) {
      detail.body = text;
      detail.updatedAt = theirs.updated_at;
    }
    if (!e.dirty && ed === e) setStatus("Saved");
    return true;
  }
  e.adopted = 0;
  e.conflict = true;
  e.theirs = { body: theirs.body_md || "", updatedAt: theirs.updated_at };
  if (/changed somewhere else/.test(error.message))
    setStatus("This page changed somewhere else.", true, true);
  else setStatus(`${error.message} Your text is still here.`, true);
  return false;
}

async function keepCopy(e, body, reason) {
  await api(`/api/v2/space/${e.id}/body`, {
    method: "PUT",
    body: JSON.stringify({
      body_md: body,
      base_updated_at: e.base,
      reason,
    }),
  });
}

// "Keep mine": their version goes to history, then ours is saved over it.
async function keepMine() {
  const e = ed;
  if (!e || !e.conflict) return;
  try {
    const now = (await api(`/api/v2/space/${e.id}`)).node;
    if ((now.body_md || "").trim())
      await keepCopy(e, now.body_md, "other version");
    e.base = now.updated_at;
    e.conflict = false;
    e.dirty = true;
    setStatus("Saving…");
    await flush(e);
  } catch (error) {
    setStatus(error.message, true, e.conflict);
  }
}

// "Load theirs": our text goes to history first, then their page is shown.
async function loadTheirs() {
  const e = ed;
  if (!e || !e.conflict) return;
  try {
    const now = (await api(`/api/v2/space/${e.id}`)).node;
    await keepCopy(e, e.text, "unsaved copy");
    e.text = now.body_md || "";
    e.base = now.updated_at;
    e.conflict = false;
    e.dirty = false;
    if (detail && detail.key === String(e.id)) {
      detail.body = e.text;
      detail.updatedAt = now.updated_at;
    }
    const ta = $("#edta");
    if (ta) ta.value = e.text;
    pv();
    const h = $("#histlink");
    if (h) h.hidden = false;
    setStatus("Showing the other version. Your text is in History.");
  } catch (error) {
    setStatus(error.message, true, e.conflict);
  }
}

// Leaving the page: warn while text is unsaved, and send what we have.
function unsaved() {
  return Boolean(ed && (ed.dirty || ed.saving));
}

window.addEventListener("beforeunload", (event) => {
  if (!unsaved()) return;
  event.preventDefault();
  event.returnValue = "";
});

function flushOnLeave() {
  const e = ed;
  if (!e || !e.dirty || e.saving || e.text.length >= 20000) return;
  clearTimeout(e.t);
  const text = e.text;
  const headers = { "Content-Type": "application/json" };
  if (csrf) headers["X-CSRF-Token"] = csrf;
  const body = { body_md: text, base_updated_at: e.base };
  if (e.conflict) body.reason = "unsaved copy";
  fetch(`/api/v2/space/${e.id}/body`, {
    method: "PUT",
    headers,
    body: JSON.stringify(body),
    keepalive: true,
  })
    .then((r) => (r.ok ? r.json() : null))
    .then((r) => {
      if (!r || e.conflict) return;
      e.base = r.updated_at;
      if (e.text === text) {
        e.dirty = false;
        if (ed === e) setStatus("Saved");
      }
    })
    .catch(() => {});
}

window.addEventListener("pagehide", flushOnLeave);
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "hidden") flushOnLeave();
});

async function done() {
  const e = ed;
  if (!e) return;
  clearTimeout(e.t);
  await flush(e);
  if (e.dirty || e.conflict) return; // keep the text on screen
  ed = null;
  const n = get(e.id);
  const tidyId = e.convertTidy;
  await reload();
  const b = $("[data-act=edit]");
  if (b) b.focus();
  if (n && tidyId) {
    const par = get(n.p);
    toast(
      `‘${n.name}’ is now a written page${par ? ` inside ${par.name}` : ""}.`,
      tidyId,
    );
  } else toast("Saved.");
}

function fmtMd(k) {
  const ta = $("#edta");
  if (!ta) return;
  const v = ta.value;
  const s = ta.selectionStart;
  const e = ta.selectionEnd;
  const sl = v.slice(s, e);
  const rep = (a, b, t, cs, ce) => {
    ta.focus();
    ta.setRangeText(t, a, b, "end");
    ta.setSelectionRange(cs, ce);
    ta.dispatchEvent(new Event("input"));
  };
  const wrap = (l, r, ph) => {
    const m = sl || ph;
    rep(s, e, l + m + r, s + l.length, s + l.length + m.length);
  };
  const line = (pf) => {
    const ls = v.lastIndexOf("\n", s - 1) + 1;
    const bl = v.slice(ls, e);
    const nb = bl
      .split("\n")
      .map((x) => pf + x)
      .join("\n");
    rep(ls, e, nb, s + pf.length, e + nb.length - bl.length);
  };
  if (k === "h") line("## ");
  else if (k === "b") wrap("**", "**", "bold");
  else if (k === "i") wrap("*", "*", "italic");
  else if (k === "ul") line("- ");
  else if (k === "task") line("- [ ] ");
  else if (k === "code") wrap("`", "`", "code");
  else if (k === "wiki") wrap("[[", "]]", "Page");
  else if (k === "link") {
    const m = sl || "text";
    const t = `[${m}](https://)`;
    rep(s, e, t, s + m.length + 3, s + t.length - 1);
  } else if (k === "table") {
    const t = `${s && v[s - 1] !== "\n" ? "\n\n" : ""}| Column | Column |\n|---|---|\n| Cell | Cell |\n`;
    rep(s, e, t, s + t.indexOf("Column"), s + t.indexOf("Column") + 6);
  }
}

function acUpdate() {
  const ta = $("#edta");
  const ul = $("#ac");
  if (!ta) return;
  const m = /\[\[([^\]\n]*)$/.exec(ta.value.slice(0, ta.selectionStart));
  if (!m) {
    ul.hidden = true;
    return;
  }
  const f = m[1].toLowerCase();
  acs.items = N.filter(
    (n) =>
      n.id !== String(ed.id) &&
      n.kind !== "group" &&
      n.name.toLowerCase().includes(f),
  )
    .sort(byNameSort)
    .slice(0, 6);
  acs.i = 0;
  acs.start = ta.selectionStart - m[0].length;
  acRender();
}

function acRender() {
  const ul = $("#ac");
  ul.hidden = !acs.items.length;
  ul.innerHTML = acs.items
    .map(
      (n, i) =>
        `<li role="option" aria-selected="${i === acs.i}" data-i="${i}">${esc(n.name)}</li>`,
    )
    .join("");
  ul.onmousedown = (e) => {
    const li = e.target.closest("li");
    if (li) {
      e.preventDefault();
      acPick(+li.dataset.i);
    }
  };
}

function acPick(i) {
  const ta = $("#edta");
  const n = acs.items[i];
  if (!n) return;
  let end = ta.selectionEnd;
  if (ta.value.slice(end, end + 2) === "]]") end += 2;
  ta.setRangeText(`[[${n.name}]]`, acs.start, end, "end");
  $("#ac").hidden = true;
  ta.focus();
  ta.dispatchEvent(new Event("input"));
}

async function showHistory() {
  const box = $("#hist");
  if (box.innerHTML) {
    box.innerHTML = "";
    return;
  }
  await flush(ed);
  try {
    const r = await api(`/api/v2/space/${ed.id}/history?limit=3`);
    const h = r.history;
    box.innerHTML = `<div class="hist"><h3>Earlier versions</h3>${
      h.length
        ? h
            .map(
              (x) =>
                `<div class="hv"><span><b>${esc(new Date(x.created_at).toLocaleString(undefined, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }))}</b> <small>${x.reason && x.reason !== "edit" ? `${esc(x.reason)} · ` : ""}${x.chars} characters · ${esc(x.preview)}</small></span><button data-restore="${x.id}">Restore</button></div>`,
            )
            .join("")
        : '<p class="empty" style="margin:0">No earlier versions yet.</p>'
    }</div>`;
  } catch (error) {
    fail(error);
  }
}

async function restore(rev) {
  if (!ed) return;
  const e = ed;
  await flush(e);
  showError("");
  try {
    const r = await api(`/api/v2/space/${e.id}/history/${rev}/restore`, {
      method: "POST",
      body: JSON.stringify({ base_updated_at: e.base }),
    });
    e.text = r.body_md;
    e.base = r.updated_at;
    e.dirty = false;
    e.conflict = false;
    e.saved = true;
    if (detail) {
      detail.body = r.body_md;
      detail.updatedAt = r.updated_at;
    }
    const ta = $("#edta");
    if (ta) ta.value = r.body_md;
    pv();
    setStatus("Saved");
    $("#hist").innerHTML = "";
    // The body just replaced is the newest history entry: undo restores it.
    let back = null;
    try {
      back = (await api(`/api/v2/space/${e.id}/history?limit=1`)).history[0];
    } catch {
      // no undo offered
    }
    toast("Restored the earlier version.", null, back ? back.id : null);
  } catch (error) {
    fail(error);
  }
}

// ---- Toast and undo ----

function toast(msg, tidyId, restoreRev) {
  const t = $("#toast");
  t.hidden = false;
  const canUndo = tidyId || restoreRev;
  t.innerHTML = `<span>${esc(msg)}</span>${canUndo ? "<button>Undo</button>" : ""}`;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), 9000);
  if (!canUndo) return;
  t.querySelector("button").onclick = async () => {
    t.hidden = true;
    showError("");
    try {
      if (tidyId)
        await api(`/api/v2/space/tidy/${tidyId}/undo`, {
          method: "POST",
          body: "{}",
        });
      else if (ed) await restore(restoreRev);
      else
        await api(`/api/v2/space/${sel}/history/${restoreRev}/restore`, {
          method: "POST",
          body: JSON.stringify({
            base_updated_at: detail ? detail.updatedAt : undefined,
          }),
        });
      await reload();
      if (tidyId || !ed) toast("Undone.");
    } catch (error) {
      fail(error);
    }
  };
}

// ---- Actions ----

function ensureOpen(id) {
  const n = get(id);
  if (!n) return;
  if (n.type === "fa") open.add(id);
  else if (n.agent) open.add(`fa:${n.p}`);
  for (let p = n.p, i = 0; p && i < 64; i++) {
    open.add(p);
    p = (get(p) || {}).p;
  }
}

// Places push, so Back returns to the previous page; reload and the first
// default selection replace instead.
const urlFor = () =>
  view === "page"
    ? sel
      ? `/space?node=${sel}`
      : "/space"
    : `/space?view=${view}`;
function writeUrl(push) {
  const url = urlFor();
  if (url === `${location.pathname}${location.search}`) return;
  history[push ? "pushState" : "replaceState"]({ space: true }, "", url);
}

function select(id, focusTree, fromHistory) {
  const n = get(id);
  if (!n) return;
  if (ed && ed.id !== id) void leaveEditor();
  sel = id;
  foc = id;
  rebuilt = null;
  view = "page";
  fresh.delete(id);
  if (!q) ensureOpen(id);
  if (!q && n.type !== "agent" && N.some((x) => x.p === id || n.type === "fa"))
    open.add(id);
  closeRail();
  detail = null;
  if (!fromHistory) writeUrl(true);
  renderAll(focusTree);
  window.scrollTo(0, 0);
  void loadDetail();
}

async function leaveEditor() {
  const e = ed;
  if (!e) return;
  clearTimeout(e.t);
  await flush(e);
  if (ed === e) ed = null;
}

async function runTidy(body, message) {
  showError("");
  try {
    const r = await api("/api/v2/space/tidy", {
      method: "POST",
      body: JSON.stringify(body),
    });
    return { ok: true, tidyId: r.tidy_id, message };
  } catch (error) {
    fail(error);
    return { ok: false };
  }
}

const moved = (t) =>
  `Its history${t > 0 ? ` and ${f1(t)} h` : ""} moved with it.`;

async function mergeInto(sid, did, verb = "Merged") {
  const s = get(sid);
  const d = get(did);
  if (!s || !d) return;
  const r = await runTidy({
    action: verb === "Folded" ? "fold" : "merge",
    node_id: s.raw,
    target_id: d.raw,
  });
  if (!r.ok) return;
  if (sel === sid) sel = did;
  if (foc === sid) foc = did;
  ensureOpen(did);
  await reload();
  toast(`${verb} ‘${s.name}’ into ${d.name}. ${moved(s.h)}`, r.tidyId);
}

async function moveTo(sid, did) {
  const s = get(sid);
  const d = get(did);
  if (!s || !d) return;
  const r = await runTidy({
    action: "move",
    node_id: s.raw,
    parent_id: d.raw,
  });
  if (!r.ok) return;
  await reload();
  ensureOpen(sid);
  renderAll();
  toast(`Moved ‘${s.name}’ to ${d.name}. ${moved(s.h)}`, r.tidyId);
}

async function newPage(pid) {
  if (ed) await leaveEditor();
  showError("");
  const par = pid ? get(pid) : null;
  try {
    const r = await api("/api/v2/space/nodes", {
      method: "POST",
      body: JSON.stringify({
        parent_id: par ? par.raw : null,
        name: "Untitled",
      }),
    });
    if (par) open.add(pid);
    q = "";
    $("#q").value = "";
    await reload(String(r.id));
    ensureOpen(String(r.id));
    sel = String(r.id);
    foc = sel;
    view = "page";
    closeRail();
    renaming = sel;
    writeUrl(true);
    renderAll();
    toast(
      `Created a new page${par ? ` inside ${par.name}` : ""}. Name it, then write.`,
      r.tidy_id,
    );
  } catch (error) {
    fail(error);
  }
}

function startRename(id) {
  const n = get(id);
  if (!n || n.type === "fa" || id.startsWith("more:")) return;
  if (matchMedia("(max-width: 959px)").matches)
    document.querySelector(".li-menu")?.click();
  renaming = id;
  renderTree();
}

async function endRename(ok, v) {
  const id = renaming;
  const n = get(id);
  renaming = null;
  if (ok && n && v.trim() && v.trim() !== n.name) {
    const r = await runTidy({
      action: "rename",
      node_id: n.raw,
      name: v.trim(),
    });
    if (r.ok) {
      await reload();
      toast(`Renamed to ‘${v.trim()}’.`, r.tidyId);
      return;
    }
  }
  renderAll(true);
}

// ---- Menu ----

function openMenu(id, at) {
  const n = get(id);
  const par = n.p && get(n.p);
  const grp = n.kind === "group";
  const canFold = par && par.kind !== "group" && n.kind !== "product" && !grp;
  menuFor = id;
  foc = id;
  renderTree();
  const m = $("#menu");
  m.innerHTML = `<button role="menuitem" data-m="new">New page inside</button>${grp ? "" : '<button role="menuitem" data-m="move">Move to…</button><button role="menuitem" data-m="merge">Merge into…</button>'}<button role="menuitem" data-m="rename">Rename <kbd>F2</kbd></button>${canFold ? `<button role="menuitem" data-m="fold">Fold into ${esc(par.name)}</button>` : ""}${grp ? "" : '<hr role="separator"><button role="menuitem" data-m="remove" class="mute">Remove…</button>'}`;
  m.hidden = false;
  const r = (
    document.getElementById(`t-${id}`)?.querySelector(".more") || at
  ).getBoundingClientRect();
  m.style.left = `${Math.max(6, Math.min(r.left - 150, window.innerWidth - m.offsetWidth - 8))}px`;
  m.style.top = `${Math.max(6, Math.min(r.bottom + 2, window.innerHeight - m.offsetHeight - 8))}px`;
  $("button", m).focus();
}

function closeMenu(refocus) {
  const was = menuFor;
  menuFor = null;
  $("#menu").hidden = true;
  if (was) renderTree(!!refocus);
}

$("#menu").addEventListener("click", (e) => {
  const b = e.target.closest("[data-m]");
  if (!b) return;
  const id = menuFor;
  const k = b.dataset.m;
  closeMenu();
  const n = get(id);
  if (k === "new") void newPage(n.agent ? n.p : id);
  else if (k === "move" || k === "merge") pick(id, k);
  else if (k === "hist") {
    startEdit(id);
    void showHistory();
  } else if (k === "rename") startRename(id);
  else if (k === "fold") void mergeInto(id, n.p, "Folded");
  else if (k === "remove") openRemove(id);
});
$("#menu").addEventListener("keydown", (e) => {
  const bs = $$("button", $("#menu"));
  const i = bs.indexOf(document.activeElement);
  if (e.key === "ArrowDown") {
    bs[(i + 1) % bs.length].focus();
    e.preventDefault();
  } else if (e.key === "ArrowUp") {
    bs[(i + bs.length - 1) % bs.length].focus();
    e.preventDefault();
  } else if (e.key === "Home") {
    bs[0].focus();
    e.preventDefault();
  } else if (e.key === "End") {
    bs[bs.length - 1].focus();
    e.preventDefault();
  } else if (e.key === "Escape" || e.key === "Tab") {
    e.preventDefault();
    closeMenu(true);
  }
});

// ---- Remove ----

function openRemove(id) {
  const n = get(id);
  if (!n || n.kind === "group" || n.type === "fa") return;
  const par = n.p ? get(n.p) : null;
  const where = par ? par.name : "Other";
  const text = [n, ...desc(id)].some((x) => x.hasBody);
  rm = { id };
  pk = null;
  $("#dt").textContent = `Remove ‘${n.name}’?`;
  $("#dh").textContent = text
    ? "Its text is kept and can be brought back from Recently removed."
    : "Nothing is deleted. You can bring it back from Recently removed.";
  $("#dq").hidden = true;
  $("#dl").hidden = true;
  const o = $("#dopts");
  o.hidden = false;
  o.innerHTML = `<button class="primary" data-rm="hide">Hide this page</button><p>It and everything inside it leave the tree. Their time still counts under ${esc(where)}.</p>${
    n.origin === "agent"
      ? `<button data-rm="ignore">Ignore from agents</button><p>Agents' reports about ‘${esc(n.name)}’ won't create pages. Their time still counts under ${esc(where)}.</p>`
      : ""
  }<button class="danger" data-rm="delete">Delete for good…</button><p>Permanently deletes it and the agent reports about it. Your own notes and written text are kept.</p><div class="dfoot"><button data-rm="cancel">Cancel</button></div>`;
  $("#dlg").hidden = false;
  $("button", o).focus();
}

const plural = (n, w) => `${n} ${w}${n === 1 ? "" : "s"}`;

async function confirmDelete(id) {
  const n = get(id);
  if (!n) return;
  showError("");
  let c;
  try {
    c = await api(`/api/v2/space/${n.raw}/delete-preview`);
  } catch (error) {
    closePick();
    fail(error);
    return;
  }
  $("#dt").textContent = `Delete ‘${n.name}’ for good?`;
  $("#dh").textContent = "";
  const kept = c.kept_pages
    ? ` ${plural(c.kept_pages, "page")} with your written text ${c.kept_pages === 1 ? "is" : "are"} kept and move${c.kept_pages === 1 ? "s" : ""} to Recently removed.`
    : "";
  const label = c.reports
    ? `Delete ${plural(c.reports, "report")}`
    : "Delete page";
  const o = $("#dopts");
  o.innerHTML = `<p id="dconfirm" role="alert">Delete ${plural(c.reports, "agent report")} and ${plural(c.pages, "page")} for good. This can't be undone.${esc(kept)} Your own notes are kept.</p><button class="danger" data-rm="confirm-delete">${esc(label)}</button><div class="dfoot"><button data-rm="cancel">Cancel</button></div>`;
  rm = { id };
  $("button", o).focus();
}

async function deleteForGood(id) {
  const n = get(id);
  if (!n) return;
  if (ed) await leaveEditor();
  showError("");
  let r;
  try {
    r = await api(`/api/v2/space/${n.raw}/delete`, {
      method: "POST",
      body: "{}",
    });
  } catch (error) {
    fail(error);
    return;
  }
  const inside = sel === id || desc(id).some((x) => x.id === sel);
  if (inside) sel = n.p;
  if (inside || foc === id) foc = n.p || undefined;
  detail = null;
  await reload();
  renderAll(true);
  toast("Deleted for good.");
  return r;
}

async function takeAway(id, ignore) {
  const n = get(id);
  if (!n) return;
  if (ed) await leaveEditor();
  const inside = sel === id || desc(id).some((x) => x.id === sel);
  const r = await runTidy({ action: "remove", node_id: n.raw, ignore });
  if (!r.ok) return;
  if (inside) sel = n.p;
  if (inside || foc === id) foc = n.p || undefined;
  detail = null;
  await reload();
  renderAll(true);
  toast(`Removed ‘${n.name}’.`, r.tidyId);
}

async function restorePage(tidyId) {
  showError("");
  const r = gone.find((x) => String(x.tidy_id) === String(tidyId));
  try {
    await api(`/api/v2/space/tidy/${tidyId}/undo`, {
      method: "POST",
      body: "{}",
    });
    await reload();
    toast(r ? `Restored ‘${r.name}’.` : "Restored.");
  } catch (error) {
    fail(error);
  }
}

function fmtStamp(iso) {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return `${d.getDate()} ${d.toLocaleString("en", { month: "short" })}, ${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

async function restoreSnapshot(id) {
  showError("");
  try {
    await api(`/api/v2/space/snapshots/${id}/restore`, {
      method: "POST",
      body: "{}",
    });
    rebuilt = null;
    view = "page";
    await reload();
    toast("Previous Space restored.");
  } catch (error) {
    fail(error);
  }
}

// ---- Start over ----

let soFocus = null;
let soSeq = 0;
const soQuery = () =>
  `keep_written=${$("#sokw").checked}&keep_merges=${$("#sokm").checked}`;

function soRefresh() {
  const kw = $("#sokw").checked;
  const km = $("#sokm").checked;
  const fresh = !kw && !km;
  $("#soackw").hidden = !fresh;
  if (!fresh) $("#soack").checked = false;
  $("#sogo").disabled = fresh && !$("#soack").checked;
  const seq = ++soSeq;
  api(`/api/v2/space/start-over/preview?${soQuery()}`)
    .then((c) => {
      if (seq !== soSeq) return;
      $("#socnt").innerHTML =
        `About <b>${c.pages_to_rebuild} pages</b> will be rebuilt from <b>${c.events.toLocaleString("en")} events</b>. ${
          kw
            ? `<b>${c.written_pages} written pages</b> stay.`
            : `Your <b>${c.written_pages} written pages</b> move to Recently removed.`
        } ${c.merges} merges and names ${km ? "stay" : "are reset"}.`;
    })
    .catch(() => {
      if (seq === soSeq) $("#socnt").textContent = "";
    });
}

function openStartOver() {
  soFocus = document.activeElement;
  $("#sokw").checked = true;
  $("#sokm").checked = true;
  $("#soack").checked = false;
  $("#soerr").hidden = true;
  $("#sogo").textContent = "Rebuild Space";
  $("#sodlg").hidden = false;
  menuFor = null;
  soRefresh();
  $("#sokw").focus();
}

function closeStartOver() {
  $("#sodlg").hidden = true;
  if (soFocus && soFocus.focus) soFocus.focus();
}

for (const id of ["#sokw", "#sokm", "#soack"])
  $(id).addEventListener("change", soRefresh);
$("#soc").onclick = closeStartOver;
$("#sodlg").addEventListener("click", (e) => {
  if (e.target.id === "sodlg" && $("#sogo").textContent !== "Rebuilding…")
    closeStartOver();
});
$("#sodlg").addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    e.stopPropagation();
    if ($("#sogo").textContent !== "Rebuilding…") closeStartOver();
  } else if (e.key === "Tab") {
    const f = $$("#sodlg input, #sodlg button").filter(
      (x) => !x.disabled && x.offsetParent,
    );
    const a = f[0];
    const z = f[f.length - 1];
    if (e.shiftKey && document.activeElement === a) {
      e.preventDefault();
      z.focus();
    } else if (!e.shiftKey && document.activeElement === z) {
      e.preventDefault();
      a.focus();
    }
  }
});
$("#sogo").onclick = async () => {
  const b = $("#sogo");
  b.disabled = true;
  b.textContent = "Rebuilding…";
  $("#soerr").hidden = true;
  try {
    const r = await api("/api/v2/space/start-over", {
      method: "POST",
      body: JSON.stringify({
        keep_written: $("#sokw").checked,
        keep_merges: $("#sokm").checked,
      }),
    });
    $("#sodlg").hidden = true;
    view = "page";
    rebuilt = { events: r.events };
    await reload();
    toastRebuilt(r.snapshot_id);
    $("#content").scrollTop = 0;
  } catch (error) {
    b.textContent = "Rebuild Space";
    b.disabled = false;
    $("#soerr").textContent =
      error.status === 409 || error.status === 400
        ? error.message
        : "Space could not be rebuilt. Nothing was changed.";
    $("#soerr").hidden = false;
  }
};

function toastRebuilt(snapshotId) {
  const t = $("#toast");
  t.hidden = false;
  t.innerHTML = "<span>Space rebuilt.</span><button>Undo</button>";
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), 9000);
  t.querySelector("button").onclick = () => {
    t.hidden = true;
    void restoreSnapshot(snapshotId);
  };
}

// ---- Destination picker ----

function pick(id, k) {
  const n = get(id);
  pk = { id, k };
  const ex = new Set([id, ...desc(id).map((x) => x.id)]);
  pk.c = N.filter(
    (x) =>
      !x.agent &&
      !ex.has(x.id) &&
      (k === "move" || (x.kind !== "group" && x.kind === n.kind)),
  )
    .map((x) => ({
      id: x.id,
      l: path(x)
        .map((y) => y.name)
        .join(" › "),
    }))
    .sort((a, b) => a.l.localeCompare(b.l));
  $("#dt").textContent =
    `${k === "move" ? "Move" : "Merge"} ‘${n.name}’ ${k === "move" ? "to" : "into"}…`;
  $("#dh").textContent = "Its history and hours go with it. You can undo.";
  $("#dq").value = "";
  $("#dlg").hidden = false;
  pickList();
  $("#dq").focus();
}

function pickList() {
  const f = $("#dq").value.toLowerCase();
  $("#dl").innerHTML =
    pk.c
      .filter((c) => c.l.toLowerCase().includes(f))
      .slice(0, 200)
      .map((c) => `<li><button data-id="${c.id}">${esc(c.l)}</button></li>`)
      .join("") || '<li class="empty" style="margin:8px">No matches</li>';
}

function closePick() {
  $("#dlg").hidden = true;
  pk = null;
  rm = null;
  $("#dopts").hidden = true;
  $("#dq").hidden = false;
  $("#dl").hidden = false;
  renderTree(true);
}
$("#dq").oninput = () => pk && pickList();
$("#dlg").addEventListener("click", (e) => {
  const o = e.target.closest("#dopts button");
  if (o && rm) {
    const { id } = rm;
    const k = o.dataset.rm;
    if (k === "delete") {
      void confirmDelete(id);
      return;
    }
    closePick();
    if (k === "confirm-delete") void deleteForGood(id);
    else if (k !== "cancel") void takeAway(id, k === "ignore");
    return;
  }
  const b = e.target.closest("#dl button");
  if (b) {
    const p = pk;
    $("#dlg").hidden = true;
    pk = null;
    if (p.k === "move") void moveTo(p.id, b.dataset.id);
    else void mergeInto(p.id, b.dataset.id);
  } else if (e.target.id === "dlg") closePick();
});
$("#dlg").addEventListener("keydown", (e) => {
  if (rm) {
    const os = $$("#dopts button");
    const j = os.indexOf(document.activeElement);
    if (e.key === "Escape") closePick();
    else if (e.key === "ArrowDown") os[(j + 1) % os.length].focus();
    else if (e.key === "ArrowUp") os[(j + os.length - 1) % os.length].focus();
    else if (e.key === "Tab")
      os[(j + (e.shiftKey ? os.length - 1 : 1)) % os.length].focus();
    else return;
    e.preventDefault();
    return;
  }
  const bs = $$("#dl button");
  const i = bs.indexOf(document.activeElement);
  if (e.key === "Escape") closePick();
  else if (e.key === "ArrowDown") {
    (bs[i + 1] || bs[0] || { focus() {} }).focus();
    e.preventDefault();
  } else if (e.key === "ArrowUp") {
    (i <= 0 ? $("#dq") : bs[i - 1]).focus();
    e.preventDefault();
  } else if (e.key === "Enter" && i < 0 && bs[0]) bs[0].click();
});

// ---- Tree events ----

function toggle(id, v) {
  const R = window._R.find((r) => r.id === id);
  if (!R || q) return;
  const o = v === undefined ? !open.has(id) : v;
  if (o) open.add(id);
  else open.delete(id);
}

$("#tree").addEventListener("click", (e) => {
  const li = e.target.closest(".row");
  if (!li) return;
  const id = li.dataset.id;
  if (e.target.closest(".more")) {
    e.stopPropagation();
    return openMenu(id, e.target.closest(".more"));
  }
  if (e.target.closest(".ren")) return;
  if (id.startsWith("more:")) {
    older.add(id.slice(5));
    foc = id;
    return renderTree(true);
  }
  if (e.target.closest(".chev") && li.hasAttribute("aria-expanded") && !q) {
    toggle(id);
    foc = id;
    return renderTree(true);
  }
  select(id, true);
});
$("#tree").addEventListener("dblclick", (e) => {
  if (e.target.closest(".lbl") && !q) {
    const li = e.target.closest(".row");
    if (li.dataset.id.indexOf(":") < 0) startRename(li.dataset.id);
  }
});
$("#tree").addEventListener("keydown", (e) => {
  if (e.target.classList.contains("ren")) {
    if (e.key === "Enter") {
      e.preventDefault();
      void endRename(1, e.target.value);
    } else if (e.key === "Escape") {
      e.stopPropagation();
      void endRename(0);
    }
    return;
  }
  const R = window._R;
  const i = R.findIndex((r) => r.id === foc);
  const r = R[i];
  if (!r) return;
  const go = (j) => {
    j = Math.max(0, Math.min(R.length - 1, j));
    foc = R[j].id;
    renderTree(true);
  };
  let h = 1;
  switch (e.key) {
    case "ArrowDown":
      go(i + 1);
      break;
    case "ArrowUp":
      go(i - 1);
      break;
    case "Home":
      go(0);
      break;
    case "End":
      go(R.length - 1);
      break;
    case "ArrowRight":
      if (r.exp === false) {
        toggle(r.id, true);
        renderTree(true);
      } else if (r.exp) go(i + 1);
      break;
    case "ArrowLeft":
      if (r.exp === true && !q) {
        toggle(r.id, false);
        renderTree(true);
      } else {
        const n = r.fa
          ? { p: r.id.slice(3) }
          : r.more
            ? { p: r.id.slice(5), agent: 1 }
            : r.n;
        const pid = n.agent || r.more ? `fa:${n.p}` : n.p;
        const j = R.findIndex((x) => x.id === pid);
        if (j >= 0) go(j);
      }
      break;
    case "Enter":
    case " ":
      if (r.more) {
        older.add(r.id.slice(5));
        renderTree(true);
      } else select(r.id, true);
      break;
    case "F2":
      startRename(r.id);
      break;
    case "Delete":
      if (r.n && !r.fa && !r.more) openRemove(r.id);
      else h = 0;
      break;
    case "ContextMenu":
      if (r.n && !r.fa)
        openMenu(r.id, document.querySelector(`#t-${CSS.escape(r.id)} .more`));
      break;
    case "F10":
      if (e.shiftKey && r.n && !r.fa)
        openMenu(r.id, document.querySelector(`#t-${CSS.escape(r.id)} .more`));
      else h = 0;
      break;
    default:
      h = 0;
  }
  if (h) e.preventDefault();
});
$("#tree").addEventListener("focusout", (e) => {
  if (e.target.classList.contains("ren") && renaming)
    void endRename(1, e.target.value);
});
$("#tree").addEventListener("focusin", (e) => {
  const li = e.target.closest(".row");
  if (li && li.dataset.id !== foc && !e.target.classList.contains("ren")) {
    $$('#tree [tabindex="0"]').forEach((x) => (x.tabIndex = -1));
    foc = li.dataset.id;
    li.tabIndex = 0;
  }
});

// ---- Search and global keys ----

$("#q").addEventListener("input", (e) => {
  q = e.target.value;
  renderTree();
});
$("#q").addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    if (q) {
      q = "";
      e.target.value = "";
      renderTree();
    } else renderTree(true);
    e.preventDefault();
  } else if (e.key === "ArrowDown" || e.key === "Enter") {
    const R = window._R;
    if (R.length) {
      foc = (
        R.find((r) => q && R.mt && R.mt.has(r.id)) ||
        R.find((r) => r.id === foc) ||
        R[0]
      ).id;
      renderTree(true);
    }
    e.preventDefault();
  }
});
document.addEventListener("keydown", (e) => {
  const t = e.target.tagName;
  const typing = t === "INPUT" || t === "TEXTAREA" || t === "SELECT";
  if (
    e.key === "e" &&
    !ed &&
    !typing &&
    !e.metaKey &&
    !e.ctrlKey &&
    !e.altKey &&
    view === "page" &&
    sel &&
    !sel.startsWith("fa:") &&
    !menuFor &&
    $("#dlg").hidden &&
    $("#content").querySelector("[data-act=edit]")
  ) {
    e.preventDefault();
    return startEdit(sel);
  }
});
registerKeys({
  search: () => {
    $("#q").focus();
    $("#q").select();
  },
});
$("#tidyLink").onclick = (e) => {
  e.preventDefault();
  view = "tidy";
  closeRail();
  writeUrl(true);
  renderAll();
  window.scrollTo(0, 0);
};

document.addEventListener("click", (e) => {
  if (
    !e.target.closest("#menu") &&
    !e.target.closest(".more") &&
    !e.target.closest("[data-act=pagemenu]") &&
    menuFor
  )
    closeMenu();
  const tb = e.target.closest("[data-tab]");
  if (tb && ed) {
    ed.tab = tb.dataset.tab;
    const n = get(ed.id);
    const keep = ed.text;
    startEditKeep(n, keep);
    const t = $("#edta");
    if (t) t.focus();
    else tb.focus();
    return;
  }
  const fm = e.target.closest("[data-fmt]");
  if (fm) fmtMd(fm.dataset.fmt);
  const rs = e.target.closest("[data-restore]");
  if (rs) void restore(+rs.dataset.restore);
  const srt = e.target.closest("[data-sort]");
  if (srt) {
    agentSort = srt.dataset.sort;
    for (const b of $$("[data-sort]"))
      b.setAttribute("aria-pressed", String(b === srt));
    const n = get(sel);
    if (n && n.type === "fa") paintAgents(ags(n.p));
    return;
  }
  const go = e.target.closest("[data-go]");
  if (go) {
    e.preventDefault();
    return select(go.dataset.go);
  }
  const a = e.target.closest("[data-act]");
  if (!a) return;
  const k = a.dataset.act;
  const id = a.dataset.id;
  if (k === "import") {
    e.preventDefault();
    void importNotes();
  } else if (k === "pagemenu") {
    if (menuFor) closeMenu();
    else openPageMenu(a);
  } else if (k === "edit") startEdit(sel);
  else if (k === "done") void done();
  else if (k === "keepmine") void keepMine();
  else if (k === "loadtheirs") void loadTheirs();
  else if (k === "hist") {
    e.preventDefault();
    void showHistory();
  } else if (k === "newhere") {
    const n = get(sel);
    void newPage(!n ? null : n.type === "fa" || n.agent ? n.p : n.id);
  } else if (k === "tidy") {
    const t = sugg.find((x) => `${x.src}:${x.dst}` === id);
    if (t)
      void (t.kind === "merge"
        ? mergeInto(t.src, t.dst)
        : moveTo(t.src, t.dst));
  } else if (k === "no") {
    const t = sugg.find((x) => `${x.src}:${x.dst}` === id);
    if (t) void dismiss(t);
  } else if (k === "movepick") pick(id, "move");
  else if (k === "gone") {
    e.preventDefault();
    view = "removed";
    closeRail();
    writeUrl(true);
    renderAll();
    window.scrollTo(0, 0);
  } else if (k === "restore") void restorePage(id);
  else if (k === "restoresnap" || k === "restoresnapno") {
    confirmSnap = k === "restoresnap";
    renderAll();
    $(`[data-act="${confirmSnap ? "restoresnapgo" : "restoresnap"}"]`)?.focus();
  } else if (k === "restoresnapgo") {
    confirmSnap = false;
    void restoreSnapshot(id);
  } else if (k === "startover") {
    e.preventDefault();
    openStartOver();
  }
});

addEventListener("popstate", async () => {
  if (!loaded) return;
  const params = new URLSearchParams(location.search);
  const wanted = params.get("view");
  if (ed) {
    const e = ed;
    clearTimeout(e.t);
    await flush(e);
    if (e.dirty || e.conflict) {
      // Never drop unsaved text on Back: stay on this page and say why.
      history.pushState({ space: true }, "", urlFor());
      showError(
        "Your changes to this page are not saved yet. Resolve them before leaving.",
      );
      return;
    }
    if (ed === e) ed = null;
  }
  if (wanted === "tidy" || wanted === "removed") {
    view = wanted;
    closeRail();
    renderAll();
    return;
  }
  const node = params.get("node");
  if (node && get(node)) select(node, false, true);
  else {
    view = "page";
    sel = null;
    detail = null;
    renderAll();
  }
});

function openPageMenu(button) {
  const n = get(sel);
  if (!n || n.type === "fa") return;
  const grp = n.kind === "group";
  menuFor = sel;
  renderTree();
  const m = $("#menu");
  m.innerHTML = `<button role="menuitem" data-m="rename">Rename</button>${grp ? "" : '<button role="menuitem" data-m="move">Move to…</button><button role="menuitem" data-m="merge">Merge into…</button><button role="menuitem" data-m="hist">History</button><hr role="separator"><button role="menuitem" data-m="remove" class="mute">Remove…</button>'}`;
  m.hidden = false;
  const r = button.getBoundingClientRect();
  m.style.left = `${Math.max(6, Math.min(r.right - m.offsetWidth, window.innerWidth - m.offsetWidth - 8))}px`;
  m.style.top = `${Math.max(6, Math.min(r.bottom + 4, window.innerHeight - m.offsetHeight - 8))}px`;
  $("button", m).focus();
}

document.addEventListener("input", (e) => {
  if (e.target.id !== "faq") return;
  agentSearch = e.target.value;
  const n = get(sel);
  if (n && n.type === "fa") paintAgents(ags(n.p));
});

// Re-render the editor shell (view switch) without losing the text.
function startEditKeep(n, text) {
  const e = ed;
  const crumbs = crumbsFor(n, false);
  const meta = [...(detail?.repos || []), n.agent ? "from agents" : ""]
    .filter(Boolean)
    .join(" · ");
  $("#content").innerHTML =
    `<div class="pg wide">${browseBtn}<nav class="crumb" aria-label="Breadcrumb">${crumbs.join("<i>›</i>")}</nav><div class="hrow"><h1>${esc(n.name)}</h1></div>${meta ? `<p class="meta">${esc(meta)}</p>` : ""}${editorHtml(n)}</div>`;
  e.text = text;
  bindEd();
  if (e.conflict) setStatus(e.status, true, !e.status.includes("still here"));
}

async function dismiss(t) {
  showError("");
  try {
    await api("/api/v2/space/hints/dismiss", {
      method: "POST",
      body: JSON.stringify({
        variant_id: get(t.src).raw,
        target_id: get(t.dst).raw,
      }),
    });
    await reload();
    toast("Okay, we will not suggest that again.");
  } catch (error) {
    fail(error);
  }
}

async function importNotes() {
  showError("");
  try {
    const r = await api("/api/v2/space/import", { method: "POST", body: "{}" });
    await reload();
    toast(
      r.notes ? `Imported ${r.notes} pages.` : "No pages found to import.",
      r.tidy_id,
    );
  } catch (error) {
    fail(error);
  }
}

// ---- Loading ----

function loadOpen() {
  try {
    const raw = localStorage.getItem("space.expanded");
    if (raw == null) return null;
    const list = JSON.parse(raw);
    if (!Array.isArray(list)) return null;
    return new Set(list.map(String).filter((id) => /^(fa:)?\d+$/.test(id)));
  } catch {
    return null;
  }
}

async function reload(selectId) {
  hideNotice("offline");
  const [space, tidy, hidden] = await Promise.all([
    api("/api/v2/space"),
    api("/api/v2/space/suggestions").catch(() => ({ suggestions: [] })),
    api("/api/v2/space/removed").catch(() => ({ removed: [] })),
  ]);
  N = adapt(space.nodes);
  gone = hidden.removed || [];
  prevSpace = hidden.snapshot || null;
  fresh = new Set((space.fresh || []).map(String));
  importInfo = space.import || importInfo;
  sugg = (tidy.suggestions || []).map((s) => ({
    kind: s.kind,
    src: String(s.src_id),
    dst: String(s.dst_id),
  }));
  if (selectId && get(selectId)) sel = selectId;
  if (sel && !sel.startsWith("fa:") && !get(sel)) sel = null;
  if (sel && sel.startsWith("fa:") && !get(sel.slice(3))) sel = null;
  if (!loaded) {
    const stored = loadOpen();
    if (stored) open = stored;
    else {
      N.filter((n) => !n.p && n.kind === "group").forEach((n) =>
        open.add(n.id),
      );
    }
    const products = N.filter((n) => n.kind === "product").sort((a, b) =>
      b.last.localeCompare(a.last),
    );
    const params = new URLSearchParams(location.search);
    const want = params.get("node");
    if (want && get(want)) sel = want;
    if (["tidy", "removed"].includes(params.get("view")))
      view = params.get("view");
    if (!sel && hasCurated() && products[0]) sel = products[0].id;
    if (!stored && products[0]) {
      ensureOpen(products[0].id);
      open.add(products[0].id);
      if (!hasCurated()) {
        products.slice(0, 2).forEach((p) => {
          open.add(p.id);
          open.add(`fa:${p.id}`);
        });
      }
    }
    if (sel) ensureOpen(sel);
    loaded = true;
  }
  $("#layout").hidden = false;
  $("#sp-status").textContent = "";
  writeUrl(false);
  renderAll();
  await loadDetail();
}

async function boot() {
  hideNotice("offline");
  hideNotice("signedout");
  try {
    const session = await api("/api/v2/auth/session");
    csrf = session.csrf_token || null;
  } catch (error) {
    $("#sp-status").textContent = "";
    fail(error);
    return;
  }
  setLocked(!csrf, { onSignedIn: () => boot() });
  $("#sp-status").textContent = "Loading…";
  try {
    await reload();
  } catch (error) {
    $("#sp-status").textContent = "";
    fail(error);
  }
}

void boot();
