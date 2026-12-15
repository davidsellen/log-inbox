// Quick-add line with a Space combobox: "[Sweet CRM › Onboarding] customer call 45m".
// The same parsing rules as the Time report quick add (and the server), packaged
// so another page can reuse them. The caller decides where the line is sent.
//
// createQuickAdd({
//   host,            element to fill
//   label,           accessible name of the input
//   placeholder,
//   requireDuration, false = a line without a duration is a note
//   getNodes,        () => Space nodes for suggestions
//   submit,          async (line, editToken) => void; throw to keep the line
// })

const DURATION_RE =
  /(?<![\w.,])(?:(\d+(?:[.,]\d+)?)\s*(?:timmar|tim|hours?|hrs?|h)(?![a-z])(?:(\d{1,2})(?!\d)|\s(\d{1,2})\s?m(?:in)?(?![a-z]))?|(\d+)\s*(?:minutes?|mins?|m)(?![a-z]))/gi;
const low = (text) => text.toLowerCase();

export const formatDuration = (minutes) => {
  const total = Math.round(minutes);
  if (total < 60) return `${total}m`;
  const rest = total % 60;
  return `${Math.floor(total / 60)}h${rest ? String(rest).padStart(2, "0") : ""}`;
};

export function parseDurations(text) {
  return [...text.matchAll(DURATION_RE)].map((match) => {
    const minutes =
      match[4] != null
        ? Number(match[4])
        : parseFloat(match[1].replace(",", ".")) * 60 +
          Number(match[2] || match[3] || 0);
    return { text: match[0], minutes: Math.round(minutes), index: match.index };
  });
}

// A bare number at the end ("call 45") that is not a duration.
const dangling = (rest, durations) => {
  if (durations.length) return "";
  const match = rest.trim().match(/(?<![\w.,#-])(\d+(?:[.,]\d+)?)$/);
  return match ? match[1] : "";
};

const node = (tag, className = "", text = "") => {
  const item = document.createElement(tag);
  if (className) item.className = className;
  if (text) item.textContent = text;
  return item;
};

let instances = 0;

export function createQuickAdd({
  host,
  label,
  placeholder = "[Sweet CRM › Onboarding] customer call 45m",
  requireDuration = false,
  getNodes = () => [],
  submit,
}) {
  const id = `qn${++instances}`;
  const state = {
    opts: [],
    active: -1,
    dismissed: false,
    ctx: null,
    busy: false,
    disabled: false,
    editToken: null,
  };

  host.replaceChildren();
  host.classList.add("qn");
  const input = node("input");
  input.type = "text";
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-expanded", "false");
  input.setAttribute("aria-controls", `${id}-options`);
  input.setAttribute("aria-autocomplete", "list");
  input.setAttribute("aria-haspopup", "listbox");
  input.setAttribute("aria-describedby", `${id}-preview`);
  input.setAttribute("aria-label", label);
  input.autocomplete = "off";
  input.spellcheck = false;
  input.placeholder = placeholder;
  const list = node("ul", "qn-options");
  list.id = `${id}-options`;
  list.hidden = true;
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "Suggestions");
  const combo = node("div", "qn-combo");
  combo.append(input, list);
  const add = node("button", "primary", "Add");
  add.type = "button";
  const row = node("div", "qn-row");
  row.append(combo, add);
  const preview = node("div", "qn-preview");
  preview.id = `${id}-preview`;
  preview.setAttribute("aria-live", "polite");
  const live = node("p", "qn-live subtle");
  live.setAttribute("role", "status");
  const error = node("p", "qn-error");
  error.setAttribute("role", "alert");
  error.hidden = true;
  host.append(row, preview, live, error);

  const say = (text, isError = false) => {
    live.textContent = isError ? "" : text;
    error.textContent = isError ? text : "";
    error.hidden = !isError;
  };

  // Space as a tree: products (any depth under groups), then pages below.
  const nodes = () => getNodes() || [];
  const products = () => nodes().filter((item) => item.kind === "product");
  const children = (parent) =>
    nodes().filter(
      (item) => item.parent_id === parent.id && item.kind !== "group",
    );
  const hasName = (item, text) =>
    low(item.name) === low(text.trim()) ||
    (item.aliases || []).some((alias) => low(alias) === low(text.trim()));
  const byRecent = (a, b) =>
    (b.last_activity || "").localeCompare(a.last_activity || "") ||
    (a.origin === "agent" ? 1 : 0) - (b.origin === "agent" ? 1 : 0) ||
    a.name.localeCompare(b.name);
  const ago = (item) => {
    if (!item.last_activity) return "";
    const [y, m, d] = item.last_activity.split("-").map(Number);
    const now = new Date();
    const days = Math.round(
      (new Date(now.getFullYear(), now.getMonth(), now.getDate(), 12) -
        new Date(y, m - 1, d, 12)) /
        86400000,
    );
    return days <= 0 ? "active today" : `${days}d ago`;
  };
  function resolveChain(names) {
    const chain = [];
    let parent = null;
    let known = true;
    names.forEach((name, depth) => {
      const pool = depth === 0 ? products() : parent ? children(parent) : [];
      const found = known ? pool.find((item) => hasName(item, name)) : null;
      if (!found) known = false;
      chain.push({ name: found ? found.name : name, node: found || null });
      parent = found || null;
    });
    return chain;
  }

  function parseLine(value) {
    const tag = value.match(/\[([^\]]*)\]/);
    const open = !tag && value.includes("[");
    let rest = value;
    let path = [];
    if (tag) {
      rest = value.replace(tag[0], " ");
      path = resolveChain(
        tag[1]
          .split(/\s*[›/]\s*/)
          .map((part) => part.trim())
          .filter(Boolean),
      );
    } else if (open) rest = value.slice(0, value.indexOf("["));
    const durations = parseDurations(rest);
    let description = rest;
    if (durations.length === 1)
      description = description.replace(durations[0].text, " ");
    return {
      path,
      open,
      durations,
      dangling: dangling(rest, durations),
      description: description.replace(/\s+/g, " ").trim(),
    };
  }

  function renderPreview() {
    if (!input.value.trim()) {
      preview.replaceChildren(
        node("span", "subtle", "Your entry will be previewed here."),
      );
      return { ok: false, parsed: null };
    }
    const parsed = parseLine(input.value);
    const parts = [];
    const warn = (text) => node("span", "qn-warn", text);
    let ok = false;
    if (parsed.open) parts.push(warn("Close the product tag with ]"));
    else if (parsed.durations.length > 1) {
      parts.push(
        warn(`${parsed.durations.length} durations found, pick one `),
      );
      const chips = node("span", "qn-chips");
      parsed.durations.forEach((found, index) => {
        const chip = node(
          "button",
          "qn-chip",
          `${found.text} = ${formatDuration(found.minutes)}`,
        );
        chip.type = "button";
        chip.dataset.pick = String(index);
        chips.append(chip);
      });
      parts.push(chips);
    } else if (parsed.dangling) {
      parts.push(
        warn(
          `“${parsed.dangling}” has no unit. Use ${parsed.dangling}m or ${parsed.dangling}h, or remove it`,
        ),
      );
    } else if (!parsed.durations.length) {
      if (requireDuration) parts.push(warn("Add a duration like 45m"));
      else {
        parts.push(node("b", "", "Note, no hours"));
        ok = Boolean(parsed.description || parsed.path.length);
      }
    } else if (
      parsed.durations[0].minutes <= 0 ||
      parsed.durations[0].minutes > 1440
    )
      parts.push(warn("A duration must be between 1 minute and 24 hours"));
    else {
      parts.push(
        node("b", "", `= ${formatDuration(parsed.durations[0].minutes)}`),
      );
      ok = true;
    }
    const where = parsed.path.length
      ? parsed.path
          .map((step) => step.name + (step.node ? "" : " (new)"))
          .join(" › ")
      : "Other (not placed yet, still counts)";
    const tail = node("span");
    tail.append(` · ${where} · `);
    parts.push(tail);
    parts.push(
      parsed.description
        ? document.createTextNode(parsed.description)
        : node("span", "subtle", "no description"),
    );
    preview.replaceChildren(...parts);
    return { ok, parsed };
  }

  // Where the caret is: inside [..] (product or deeper page), or right after digits.
  function caretContext() {
    const caret = input.selectionStart ?? input.value.length;
    const before = input.value.slice(0, caret);
    const start = before.lastIndexOf("[");
    if (start > -1 && before.indexOf("]", start) < 0) {
      const parts = before
        .slice(start + 1)
        .split(/\s*[›/]\s*/)
        .map((part) => part.trim());
      const query = parts.pop();
      return {
        kind: parts.length ? "page" : "product",
        start,
        caret,
        parts,
        query,
      };
    }
    const digits = before.match(/(?<![\w.,])(\d+)$/);
    return digits ? { kind: "duration", caret, digits: digits[1] } : null;
  }

  function buildOptions() {
    const ctx = caretContext();
    state.ctx = ctx;
    state.opts = [];
    if (!ctx) return;
    if (ctx.kind === "product") {
      const needle = low(ctx.query);
      products()
        .sort(byRecent)
        .forEach((item) => {
          const byName = low(item.name).includes(needle);
          const alias = (item.aliases || []).find((a) =>
            low(a).includes(needle),
          );
          if (byName || alias)
            state.opts.push({
              label: item.name,
              note: ago(item),
              sub: !byName && alias ? `also called ${alias}` : "",
              names: [item.name],
              node: item,
            });
        });
      if (ctx.query && !products().some((item) => hasName(item, ctx.query)))
        state.opts.push({
          label: `Create product “${ctx.query}”`,
          names: [ctx.query],
          create: true,
        });
    } else if (ctx.kind === "page") {
      const chain = resolveChain(ctx.parts);
      const parent = chain.at(-1);
      const names = chain.map((step) => step.name);
      ctx.parentName = parent.name;
      const needle = low(ctx.query);
      if (parent.node)
        children(parent.node)
          .filter(
            (item) =>
              low(item.name).includes(needle) ||
              (item.aliases || []).some((a) => low(a).includes(needle)),
          )
          .sort(byRecent)
          .forEach((item) =>
            state.opts.push({
              label: item.name,
              note: ago(item),
              names: [...names, item.name],
              node: item,
            }),
          );
      const exact =
        parent.node &&
        children(parent.node).some((item) => hasName(item, ctx.query));
      if (!exact)
        state.opts.push({
          label: ctx.query
            ? `Create “${ctx.query}” under ${parent.name}`
            : `Create a new feature under ${parent.name}`,
          note: ctx.query ? "" : "type a name",
          names: ctx.query ? [...names, ctx.query] : null,
          create: true,
        });
    } else {
      state.opts = [
        { label: `${ctx.digits}m`, note: "minutes", text: `${ctx.digits}m ` },
        {
          label: `${ctx.digits} min`,
          note: "minutes",
          text: `${ctx.digits} min `,
        },
      ];
    }
    state.active =
      ctx.kind === "duration" ? -1 : state.opts.length ? 0 : -1;
  }

  const optionId = (index) => `${id}-o${index}`;

  function paintOptions() {
    const open =
      !state.dismissed &&
      state.opts.length > 0 &&
      document.activeElement === input;
    input.setAttribute("aria-expanded", String(open));
    list.hidden = !open;
    if (!open) {
      input.removeAttribute("aria-activedescendant");
      return;
    }
    if (state.active >= 0)
      input.setAttribute("aria-activedescendant", optionId(state.active));
    else input.removeAttribute("aria-activedescendant");
    const { ctx } = state;
    const head = node(
      "li",
      "qn-head",
      ctx.kind === "product"
        ? "Products, recent first"
        : ctx.kind === "page"
          ? `Inside ${ctx.parentName}`
          : "Duration",
    );
    head.setAttribute("role", "presentation");
    const items = state.opts.map((opt, index) => {
      const item = node("li");
      item.id = optionId(index);
      item.setAttribute("role", "option");
      item.setAttribute("aria-selected", String(index === state.active));
      item.dataset.i = String(index);
      item.append(
        node("span", opt.create ? "qn-create" : "", opt.label),
        node(
          "span",
          `qn-note${opt.sub ? " faint" : ""}`,
          opt.sub || opt.note || "",
        ),
      );
      return item;
    });
    list.replaceChildren(head, ...items);
    document
      .getElementById(optionId(state.active))
      ?.scrollIntoView?.({ block: "nearest" });
  }

  function update() {
    buildOptions();
    paintOptions();
    return renderPreview();
  }

  function accept(index) {
    const opt = state.opts[index];
    const { ctx } = state;
    if (!opt || !ctx || (!opt.text && !opt.names)) return;
    const value = input.value;
    let before;
    let insert;
    let after = value.slice(ctx.caret);
    if (ctx.kind === "duration") {
      before = value.slice(0, ctx.caret - ctx.digits.length);
      insert = opt.text;
    } else {
      before = value.slice(0, ctx.start + 1);
      const deeper = opt.node ? children(opt.node).length > 0 : false;
      insert = opt.names.join(" › ");
      if (ctx.kind === "product" || deeper) insert += " › ";
      else {
        insert += "] ";
        after = after.replace(/^\]\s?/, "");
      }
    }
    input.value = before + insert + after;
    const caret = (before + insert).length;
    input.setSelectionRange(caret, caret);
    state.dismissed = false;
    update();
    input.focus();
  }

  function reset() {
    input.value = "";
    state.editToken = null;
    add.textContent = "Add";
    state.dismissed = false;
    update();
  }

  async function send() {
    if (state.busy || state.disabled) return;
    const result = update();
    if (!result.ok) {
      const parsed = result.parsed;
      say(
        parsed?.open
          ? "Close the product tag with ] first."
          : parsed?.durations.length > 1
            ? "Pick one duration first."
            : parsed?.dangling
              ? `Use ${parsed.dangling}m or ${parsed.dangling}h first.`
              : requireDuration
                ? "Add a duration like 45m first."
                : "Write something first.",
        true,
      );
      return;
    }
    state.busy = true;
    add.disabled = true;
    try {
      await submit(input.value, state.editToken);
      reset();
      say("");
    } catch (failure) {
      say(
        failure?.status === 0
          ? "Log Inbox could not be reached. Your line is still here; try again."
          : `Not saved: ${failure?.message || "unknown error"}`,
        true,
      );
    } finally {
      state.busy = false;
      add.disabled = state.disabled;
    }
  }

  const refresh = () => {
    state.dismissed = false;
    update();
  };
  input.addEventListener("input", () => {
    say("");
    refresh();
  });
  input.addEventListener("focus", refresh);
  input.addEventListener("click", refresh);
  input.addEventListener("blur", () => setTimeout(paintOptions, 0));
  input.addEventListener("keydown", (event) => {
    const open = input.getAttribute("aria-expanded") === "true";
    if (open && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      state.active =
        (state.active + step + state.opts.length) % state.opts.length;
      paintOptions();
    } else if (event.key === "Escape") {
      if (open) {
        event.preventDefault();
        state.dismissed = true;
        paintOptions();
      } else if (state.editToken) {
        event.preventDefault();
        reset();
        say("Edit cancelled.");
      }
    } else if (event.key === "Enter") {
      event.preventDefault();
      const picked = state.opts[state.active];
      if (open && picked && (picked.names || picked.text)) accept(state.active);
      else void send();
    } else if (event.key === "Tab" && open && !event.shiftKey) {
      const index = state.active >= 0 ? state.active : 0;
      const picked = state.opts[index];
      if (picked && (picked.names || picked.text)) {
        event.preventDefault();
        accept(index);
      }
    } else if (event.key === "ArrowDown" && !open) refresh();
    else if (["]", "[", "›", "/"].includes(event.key)) setTimeout(refresh, 0);
  });
  input.addEventListener("keyup", (event) => {
    if (event.key === "ArrowLeft" || event.key === "ArrowRight") refresh();
  });
  list.addEventListener("mousedown", (event) => event.preventDefault());
  list.addEventListener("click", (event) => {
    const item = event.target.closest("[role=option]");
    if (item) accept(Number(item.dataset.i));
  });
  add.addEventListener("click", () => void send());
  preview.addEventListener("click", (event) => {
    const chip = event.target.closest("[data-pick]");
    if (!chip) return;
    const found = parseDurations(input.value);
    const keep = found[Number(chip.dataset.pick)];
    let text = input.value;
    found
      .map((item, index) => [item, index])
      .filter(([, index]) => index !== Number(chip.dataset.pick))
      .sort((a, b) => b[0].index - a[0].index)
      .forEach(([item]) => {
        text =
          text.slice(0, item.index) + text.slice(item.index + item.text.length);
      });
    input.value = text.replace(/\s+/g, " ").trim();
    update();
    say(`Kept ${keep.text}.`);
  });
  update();

  return {
    input,
    update,
    say,
    focus() {
      input.focus();
      input.setSelectionRange(input.value.length, input.value.length);
      update();
    },
    setDisabled(value) {
      state.disabled = Boolean(value);
      input.disabled = state.disabled;
      add.disabled = state.disabled || state.busy;
    },
    // Put an existing entry back in the line; the next Add replaces it.
    startEdit(line, token) {
      state.editToken = token;
      input.value = line;
      add.textContent = "Save";
      say("Editing. Enter saves, Esc cancels.");
      this.focus();
    },
    refresh,
  };
}
