import {
  $,
  el,
  action,
  isPlainLinkClick,
  preparationRunLabel,
} from "./daily-helpers.js";
import { canonicalSection } from "./daily-navigation.js";
// Settings owns destination, automation, and migration forms and requests.
export function createSettings({
  generationModels,
  app,
  api,
  selectDay,
  selectView,
  generate,
  loadDay,
  hasPendingChanges,
}) {
  const state = {
    workspaceSettings: null,
    automation: null,
    settingsPreview: null,
    migration: null,
    agentGuidance: null,
    agentFieldsDraft: [],
    agentConnections: null,
    connectAgent: "claude_code",
    connectAddress: localStorage.getItem("logInbox.agentAddress") || "",
    initialized: false,
    saving: false,
    syncRequested: false,
  };
  const forms = {
    destination: "settings-form",
    preparation: "automation-box",
  };
  // Rail sections that own a form with unsaved-change tracking.
  const sectionForms = { sync: "destination", draft: "preparation" };
  const baselines = new Map();
  function values(section) {
    return JSON.stringify(
      [...$(forms[section]).querySelectorAll("input,textarea,select")].map(
        (input) => [input.id, input.value, input.checked],
      ),
    );
  }
  function dirty(section) {
    return Boolean(
      forms[section] &&
      state.initialized &&
      baselines.get(section) !== values(section),
    );
  }
  function updateDirtyLabels() {
    for (const link of document.querySelectorAll("[data-settings-link]")) {
      if (!link.dataset.label) link.dataset.label = link.textContent;
      const section = link.dataset.settingsLink;
      link.textContent = `${link.dataset.label}${dirty(sectionForms[section]) ? " · Unsaved" : ""}`;
      link.href = `/settings?section=${section}`;
    }
    updateSaveButtons();
    $("save-agent-guidance").disabled =
      !app.csrf || state.saving || !agentGuidanceDirty();
  }
  // Markdown sync is on only when a destination is already configured.
  function renderSync() {
    const profile = state.workspaceSettings?.active_profile;
    const on = Boolean(profile);
    const reveal = on || state.syncRequested;
    $("sync-status").textContent = on ? "On" : "Off";
    $("sync-turn-on").hidden = reveal;
    $("settings-form").hidden = !reveal;
    $("sync-summary").hidden = !on;
    $("sync-folder").textContent = profile?.daily_root || "";
    $("sync-pattern").textContent = profile?.daily_pattern || "";
  }
  function agentGuidanceDirty() {
    return (
      Boolean(state.agentGuidance) &&
      JSON.stringify(state.agentFieldsDraft) !==
        JSON.stringify(state.agentGuidance.fields)
    );
  }
  function renderAgentGuidance() {
    const data = state.agentGuidance;
    if (!data) return;
    const fieldRoot = $("agent-guidance-fields");
    fieldRoot.replaceChildren();
    const coverage = new Map(
      (data.coverage || []).map((item) => [item.field, item]),
    );
    for (const field of data.available_fields || []) {
      const label = el("label", "check-field");
      const input = document.createElement("input");
      input.type = "checkbox";
      input.value = field;
      input.checked = state.agentFieldsDraft.includes(field);
      input.disabled = !app.csrf || state.saving;
      const counts = coverage.get(field);
      const title = counts
        ? `${field.replaceAll("_", " ")} · ${counts.present} present, ${counts.missing} missing`
        : field.replaceAll("_", " ");
      label.append(input, el("span", "", title));
      fieldRoot.append(label);
    }
    const total = data.sample_size || 0;
    $("agent-guidance-coverage").textContent = total
      ? `Last 30 days · ${total}${data.sample_truncated ? "+" : ""} recent events checked. Counts show events with each recommended field.`
      : "No recent events to check yet. Send a start and terminal event to see metadata coverage.";
    const producers = (data.producers || []).map((producer) => {
      const agents = producer.agents?.length
        ? ` · ${producer.agents.join(", ")}`
        : "";
      const missing = producer.missing?.length
        ? ` · missing in recent events: ${producer.missing.map((item) => `${item.field} (${item.missing})`).join(", ")}`
        : " · all selected recommendations present";
      return `${producer.source} · ${producer.events} events${agents}${missing}`;
    });
    $("agent-guidance-sources").replaceChildren(
      ...producers.map((text) => el("p", "subtle", text)),
    );
    $("save-agent-guidance").disabled =
      !app.csrf || state.saving || !agentGuidanceDirty();
  }
  async function loadAgentGuidance() {
    loadAgentConnections();
    try {
      state.agentGuidance = await api("/api/v2/settings/agent-guidance");
      state.agentFieldsDraft = [...state.agentGuidance.fields];
      renderAgentGuidance();
    } catch (error) {
      $("agent-guidance-coverage").textContent =
        `Agent metadata guidance is unavailable: ${error.message}`;
      $("save-agent-guidance").disabled = true;
    }
  }
  async function loadAgentConnections() {
    $("agent-connect-status").textContent = "Checking…";
    try {
      state.agentConnections = await api("/api/v2/settings/agent-connections");
    } catch (error) {
      state.agentConnections = null;
      $("agent-connect-status").textContent =
        `Setup steps are unavailable: ${error.message}`;
      return;
    }
    renderAgentConnections();
  }
  function relativeTime(value) {
    const seconds = Math.max(0, (Date.now() - Date.parse(value)) / 1000);
    if (seconds < 90) return "just now";
    if (seconds < 3600) return `${Math.round(seconds / 60)} min ago`;
    if (seconds < 86400) return `${Math.round(seconds / 3600)} h ago`;
    const days = Math.round(seconds / 86400);
    return `${days} day${days === 1 ? "" : "s"} ago`;
  }
  // Commands keep {{INGEST_URL}} and {{DASHBOARD_URL}} until the owner's chosen
  // address fills them; the API key is only ever named by its variable.
  function fillAddress(text) {
    const address =
      state.connectAddress.trim().replace(/\/+$/, "") ||
      state.agentConnections?.addresses?.[0]?.url ||
      "http://127.0.0.1:8787";
    return text
      .replaceAll("{{INGEST_URL}}", address)
      .replaceAll("{{DASHBOARD_URL}}", window.location.origin);
  }
  function renderAgentConnections() {
    const data = state.agentConnections;
    if (!data) return;
    const agents = data.agents || [];
    const agent =
      agents.find((item) => item.id === state.connectAgent) || agents[0];
    if (!agent) return;
    const tabs = $("agent-connect-tabs");
    tabs.replaceChildren(
      ...agents.map((item) => {
        const tab = el("button", "agent-connect-tab", item.label);
        tab.type = "button";
        tab.setAttribute("role", "tab");
        tab.setAttribute("aria-selected", String(item.id === agent.id));
        tab.tabIndex = item.id === agent.id ? 0 : -1;
        tab.addEventListener("click", () => {
          state.connectAgent = item.id;
          renderAgentConnections();
        });
        tab.addEventListener("keydown", (event) => {
          const offset = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
          if (!offset) return;
          event.preventDefault();
          const index = agents.indexOf(item);
          state.connectAgent =
            agents[(index + offset + agents.length) % agents.length].id;
          renderAgentConnections();
          tabs.querySelector('[aria-selected="true"]')?.focus();
        });
        return tab;
      }),
    );
    const seen = agent.last_seen;
    const status = $("agent-connect-status");
    status.textContent = seen
      ? `Connected · last event ${relativeTime(seen.received_at)} from ${seen.source}`
      : `No events from ${agent.label} yet. Finish the steps, run a task, then check again.`;
    status.parentElement.classList.toggle("connected", Boolean(seen));
    const input = $("agent-connect-address");
    if (document.activeElement !== input)
      input.value = state.connectAddress || data.addresses?.[0]?.url || "";
    $("agent-connect-addresses").replaceChildren(
      ...(data.addresses || []).map((address) => {
        const option = document.createElement("option");
        option.value = address.url;
        option.label = address.label;
        return option;
      }),
    );
    const steps = $("agent-connect-steps");
    steps.replaceChildren(
      ...agent.steps.map((step, index) => {
        const item = el("li", "agent-connect-step");
        const head = el("div", "agent-connect-step-head");
        head.append(el("strong", "", step.title));
        const code = fillAddress(step.code || "");
        if (code) {
          const copy = action("Copy", () => copyStep(copy, code));
          copy.setAttribute(
            "aria-label",
            `Copy step ${index + 1}: ${step.title}`,
          );
          head.append(copy);
        }
        item.append(head, el("p", "subtle", step.note));
        if (code) item.append(el("pre", "agent-connect-code", code));
        return item;
      }),
    );
    $("agent-connect-footnote").textContent = agent.footnote || "";
  }
  async function copyStep(button, text) {
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = "Copied";
      setTimeout(() => {
        button.textContent = "Copy";
      }, 2000);
    } catch {
      pageNotice(
        "Clipboard access is unavailable. Select the text in the step and copy it manually.",
        true,
      );
    }
  }
  async function saveAgentGuidance() {
    try {
      state.saving = true;
      renderAgentGuidance();
      state.agentGuidance = await api("/api/v2/settings/agent-guidance", {
        method: "PUT",
        body: JSON.stringify({ fields: state.agentFieldsDraft }),
      });
      state.agentFieldsDraft = [...state.agentGuidance.fields];
      renderAgentGuidance();
      $("agent-guidance-coverage").textContent +=
        " Recommendations saved. The reporting rules under Connect an agent now include them; copy them into your agent instruction files again.";
      loadAgentConnections();
    } catch (error) {
      $("agent-guidance-coverage").textContent = error.message;
    } finally {
      state.saving = false;
      renderAgentGuidance();
    }
  }
  function recommendAgentField(field) {
    if (!state.agentGuidance?.available_fields.includes(field)) return;
    if (!state.agentFieldsDraft.includes(field))
      state.agentFieldsDraft.push(field);
    $("agent-guidance-panel").open = true;
    $("agent-guidance-options").open = true;
    renderAgentGuidance();
    pageNotice(
      `${field.replaceAll("_", " ")} added to the draft guidance checklist. Save recommendations, then copy the updated reporting rules under Connect an agent.`,
    );
  }
  function updateSaveButtons() {
    const allowed = !!app.csrf && !state.saving;
    $("save-automation").disabled =
      !allowed ||
      (!dirty("preparation") && !!state.automation?.saved) ||
      !$("automation-box").checkValidity();
    $("save-settings").disabled =
      !allowed ||
      !state.settingsPreview ||
      (!dirty("destination") &&
        !!state.workspaceSettings?.active_profile &&
        state.workspaceSettings.binding_matches);
  }
  function markSaved(section) {
    baselines.set(section, values(section));
    updateDirtyLabels();
  }
  function pageNotice(message, error = false) {
    const node = $("settings-page-notice");
    node.textContent = message;
    node.hidden = !message;
    node.className = `notice${error ? " error" : ""}`;
  }
  async function saving(form, task) {
    if (state.saving || !app.csrf) return;
    state.saving = true;
    const opener = document.activeElement;
    $(form).inert = true;
    try {
      await task();
    } finally {
      state.saving = false;
      $(form).inert = false;
      updateSaveButtons();
      if (
        document.activeElement === document.body ||
        $(form).contains(document.activeElement)
      ) {
        const target =
          !opener.disabled && opener.isConnected && !opener.closest("[hidden]")
            ? opener
            : $(form).querySelector('[role="status"]');
        if (target) {
          if (target !== opener) target.tabIndex = -1;
          target.focus({ preventScroll: true });
        }
      }
    }
  }
  function showSection(section) {
    section = canonicalSection(section);
    if (app.authenticated && section === "draft") void generationModels.load();
    if (section === "sync") renderSync();
    app.settingsSection = section;
    for (const panel of document.querySelectorAll("[data-settings-section]"))
      panel.hidden = panel.dataset.settingsSection !== section;
    for (const link of document.querySelectorAll("[data-settings-link]")) {
      if (link.dataset.settingsLink === section)
        link.setAttribute("aria-current", "page");
      else link.removeAttribute("aria-current");
    }
    updateDirtyLabels();
  }
  async function loadWorkspaceSettings() {
    state.workspaceSettings = await api("/api/v2/settings/workspace");
  }

  async function loadAutomation() {
    state.automation = await api("/api/v2/settings/automation");
  }

  function renderAutomationSettings() {
    const box = $("automation-box");
    const profile = state.workspaceSettings?.active_profile;
    const fields = [
      $("automation-time"),
      $("automation-catchup"),
      $("retention-raw"),
      $("retention-audit"),
      $("retention-recovery"),
    ];
    for (const field of fields)
      field.required = Boolean(profile && state.automation);
    if (!profile || !state.automation) {
      box.hidden = true;
      return;
    }
    box.hidden = false;
    const automation = state.automation;
    const settings = automation.settings;
    $("automation-enabled").checked = settings.enabled;
    $("automation-time").value = settings.generation_time;
    $("automation-catchup").value = settings.catch_up_days;
    $("retention-raw").value = settings.raw_retention_days;
    $("retention-audit").value = settings.audit_retention_days;
    $("retention-recovery").value = settings.recovery_retention_days;
    const status = $("automation-status");
    status.hidden = false;
    status.className = "notice";
    status.textContent = automation.saved
      ? `Saved. Automatic preparation is ${settings.enabled ? "on" : "off"}. Retention maintenance is active; no Markdown is written automatically.`
      : "Defaults shown. Scheduling and retention are inactive until you choose Save preparation & retention.";
    const runs = $("automation-runs");
    runs.replaceChildren();
    const recent = (automation.recent_runs || []).slice(0, 5);
    if (!recent.length) {
      runs.textContent = "No automatic preparation runs yet.";
      return;
    }
    const heading = document.createElement("strong");
    heading.textContent =
      "Schedule history. Manual generations appear in Generation timing history.";
    runs.append(heading);
    for (const run of recent) {
      const row = document.createElement("div");
      row.textContent = `${run.local_date}: ${preparationRunLabel(run, state.automation.settings, app.overview?.today)}${run.attempts > 1 ? ` (${run.attempts} attempts)` : ""}${run.last_error ? ` — ${run.last_error}` : ""}`;
      runs.append(row);
    }
  }

  function enhanceAutomationRuns() {
    const runs = $("automation-runs");
    if (!runs || !state.automation?.recent_runs?.length) return;
    const recent = (state.automation.recent_runs || []).slice(0, 5);
    runs.replaceChildren(
      el(
        "p",
        "subtle",
        "Schedule history. Manual generations appear in Generation timing history.",
      ),
    );
    for (const run of recent) {
      const row = el("div", "preparation-run");
      const failed = run.state === "failed";
      const summary = el(
        "div",
        "",
        `${run.local_date}: ${preparationRunLabel(run, state.automation.settings, app.overview?.today)}${run.attempts > 1 ? ` (${run.attempts} attempts)` : ""}`,
      );
      row.append(summary);
      if (failed) {
        const detail = document.createElement("details");
        const title = document.createElement("summary");
        title.textContent = "What this means";
        const message =
          run.last_error || "The model did not produce a usable candidate.";
        const guidance = message.includes("omitted evidence")
          ? "The model left out evidence links. Retry the day after checking that the source events are still available."
          : message.includes("structured schema")
            ? "The model returned the wrong shape. Retry once; if it repeats, disable automatic preparation and check the selected model."
            : "Preparation could not complete. Retry the day manually to see the full error.";
        detail.append(el("p", "", guidance));
        if (run.last_error) {
          const raw = document.createElement("details");
          const rawTitle = document.createElement("summary");
          rawTitle.textContent = "Show technical details";
          raw.append(rawTitle, el("div", "subtle", run.last_error));
          detail.append(raw);
        }
        row.append(detail);
        const actions = el("div", "actions");
        actions.append(
          action("Generation settings", () => openSettings("draft")),
          action("Open day", () => selectDay(run.local_date)),
          action(
            "Retry now",
            async () => {
              if (await selectDay(run.local_date)) await generate();
            },
            { primary: true, disabled: !app.csrf },
          ),
        );
        row.append(actions);
      } else if (run.state === "claimed")
        row.append(
          el(
            "div",
            "subtle",
            app.overview?.active_generation?.local_date === run.local_date
              ? "Generation is running for this day. Open the day to follow its progress."
              : "Saved scheduler claim. Open the day to check its current status.",
          ),
        );
      if (!failed)
        row.append(action("Open day", () => selectDay(run.local_date)));
      runs.append(row);
    }
  }

  function refreshAccess() {
    $("settings-readonly").hidden = !!app.csrf;
    for (const form of Object.values(forms))
      for (const control of $(form).querySelectorAll(
        "input,select,textarea,button",
      ))
        control.disabled = !app.csrf;
    $("save-settings").disabled = !app.csrf || !state.settingsPreview;
    $("commit-migration").disabled = !app.csrf || !state.migration?.ready;
    updateSaveButtons();
  }
  function prepare() {
    refreshAccess();
    renderSync();
    if (state.initialized) return;
    const profile = state.workspaceSettings?.active_profile;
    $("workspace-path").textContent =
      `Mounted workspace: ${state.workspaceSettings?.workspace_path || "Unavailable"}`;
    $("setting-timezone").value =
      profile?.timezone ||
      Intl.DateTimeFormat().resolvedOptions().timeZone ||
      "UTC";
    $("setting-daily-root").value = profile?.daily_root || "Work Log";
    $("setting-daily-pattern").value =
      profile?.daily_pattern ||
      "{year}/{month_name}/Daily log {month_name} {day}.md";
    $("setting-template").value = profile?.template_path || "";
    $("setting-link-style").value = profile?.link_style || "markdown";
    state.settingsPreview = null;
    $("settings-preview").hidden = true;
    $("save-settings").disabled = true;
    renderAutomationSettings();
    enhanceAutomationRuns();
    renderMigration();
    $("preparation-unavailable").hidden = !!profile;
    refreshAccess();
    pageNotice(
      !profile ? "Choose and save a Markdown destination to get started." : "",
    );
    state.initialized = true;
    for (const section of Object.keys(forms)) markSaved(section);
  }

  function openSettings(section) {
    const ready =
      state.workspaceSettings?.active_profile &&
      state.workspaceSettings?.binding_matches;
    return selectView(
      "settings",
      true,
      typeof section === "string" ? section : ready ? "agents" : "sync",
    );
  }

  async function loadMigration() {
    state.migration = await api("/api/v2/migration/cutover");
    renderMigration();
  }

  function renderMigration() {
    const box = $("migration-box");
    if (!state.migration) {
      box.hidden = true;
      return;
    }
    const migration = state.migration;
    const completed = migration.cutover_status === "completed";
    $("migration-label").textContent = completed
      ? "Maintenance"
      : "Older data migration";
    box.hidden = !completed && !migration.items.length;
    if (box.hidden) return;
    if (!completed) box.open = true;
    $("migration-summary").textContent = completed
      ? `Migration completed (${migration.completed_operation_id}). Preserved items remain available in app storage.`
      : `${migration.items.length} older item${migration.items.length === 1 ? "" : "s"} found. ${migration.ready ? "Ready for reviewed migration." : "Resolve the blockers below before migration."}`;
    const list = $("migration-messages");
    list.replaceChildren();
    for (const message of [...migration.blockers, ...migration.warnings]) {
      const item = document.createElement("li");
      item.textContent = message;
      list.append(item);
    }
    $("commit-migration").hidden = completed;
    $("commit-migration").disabled = !app.csrf || !migration.ready;
  }

  async function commitMigration() {
    const migration = state.migration;
    if (!migration || !migration.ready) return;
    if (
      !confirm(
        "Create a verified backup and migrate the listed legacy data? Existing Markdown notes will not be changed.",
      )
    )
      return;
    $("commit-migration").disabled = true;
    try {
      const result = await api("/api/v2/migration/cutover", {
        method: "POST",
        body: JSON.stringify({
          operation_id: migration.operation_id,
          report_digest: migration.report_digest,
        }),
      });
      await loadMigration();
      if (!dirty("preparation")) {
        await loadAutomation();
        renderAutomationSettings();
        enhanceAutomationRuns();
        markSaved("preparation");
      }
      pageNotice(
        `Migration completed. ${result.imported_items} items preserved or imported; ${result.cleaned_files} unchanged pending files cleaned. ${result.retried_preparation_runs || 0} blocked preparation run${result.retried_preparation_runs === 1 ? " was" : "s were"} queued again. Backup: ${result.backup_file}.`,
      );
    } catch (error) {
      pageNotice(error.message, true);
      $("commit-migration").disabled = false;
    }
  }

  function workspaceDraft() {
    return {
      timezone: $("setting-timezone").value,
      daily_root: $("setting-daily-root").value,
      daily_pattern: $("setting-daily-pattern").value,
      template_path: $("setting-template").value || null,
      link_style: $("setting-link-style").value,
    };
  }

  async function previewSettings(event) {
    event.preventDefault();
    try {
      const draft = workspaceDraft();
      const preview = await api("/api/v2/settings/workspace/preview", {
        method: "POST",
        body: JSON.stringify(draft),
      });
      if (JSON.stringify(draft) !== JSON.stringify(workspaceDraft())) return;
      state.settingsPreview = preview;
      $("settings-preview").textContent =
        `Example: ${state.settingsPreview.destination_example}. Nothing has been saved or created.`;
      $("settings-preview").className = "notice";
      $("settings-preview").hidden = false;
      updateSaveButtons();
    } catch (error) {
      $("settings-preview").textContent = error.message;
      $("settings-preview").className = "notice error";
      $("settings-preview").hidden = false;
      $("save-settings").disabled = true;
    }
  }

  async function saveSettings() {
    if (!state.settingsPreview) return;
    const active = state.workspaceSettings?.active_profile;
    try {
      await api("/api/v2/settings/workspace", {
        method: "PUT",
        body: JSON.stringify({
          settings: state.settingsPreview.settings,
          preview_digest: state.settingsPreview.preview_digest,
          expected_profile_id: active?.id || null,
          expected_updated_at: active?.updated_at || null,
        }),
      });
      markSaved("destination");
      await loadWorkspaceSettings();
      await loadMigration();
      if (!active) {
        await loadAutomation();
        renderAutomationSettings();
        enhanceAutomationRuns();
        markSaved("preparation");
        $("preparation-unavailable").hidden = true;
      }
      if (!app.date) {
        app.overview = await api("/api/v2/daily/overview");
        app.date = app.overview.today;
        $("day").value = app.date;
      }
      if (!hasPendingChanges()) await loadDay();
      renderSync();
      $("settings-preview").textContent =
        "Destination saved. Existing days keep their previous destinations.";
      $("save-settings").disabled = true;
      state.settingsPreview = null;
      pageNotice(
        "Daily settings saved. Existing days keep their previous destinations.",
      );
    } catch (error) {
      $("settings-preview").textContent = error.message;
      $("settings-preview").className = "notice error";
      $("settings-preview").hidden = false;
    }
  }

  async function saveAutomation() {
    const fields = [
      $("automation-time"),
      $("automation-catchup"),
      $("retention-raw"),
      $("retention-audit"),
      $("retention-recovery"),
    ];
    const invalid = fields.find((field) => !field.checkValidity());
    if (invalid) {
      invalid.reportValidity();
      return;
    }
    const button = $("save-automation");
    button.disabled = true;
    const status = $("automation-status");
    try {
      const result = await api("/api/v2/settings/automation", {
        method: "PUT",
        body: JSON.stringify({
          enabled: $("automation-enabled").checked,
          generation_time: $("automation-time").value,
          catch_up_days: Number($("automation-catchup").value),
          raw_retention_days: Number($("retention-raw").value),
          audit_retention_days: Number($("retention-audit").value),
          recovery_retention_days: Number($("retention-recovery").value),
          expected_updated_at: state.automation?.saved
            ? state.automation.settings.updated_at
            : null,
        }),
      });
      await loadAutomation();
      renderAutomationSettings();
      enhanceAutomationRuns();
      markSaved("preparation");
      if (result.requeued_failed_runs)
        status.textContent = `Saved. Requeued ${result.requeued_failed_runs} failed preparation run${result.requeued_failed_runs === 1 ? "" : "s"}; they will retry automatically. No Markdown is written automatically.`;
      if (!hasPendingChanges()) await loadDay();
    } catch (error) {
      status.textContent = error.message;
      status.className = "notice error";
      status.hidden = false;
    } finally {
      button.disabled = false;
    }
  }
  function bindEvents() {
    for (const link of document.querySelectorAll("[data-settings-link]"))
      link.addEventListener("click", (event) => {
        if (!isPlainLinkClick(event)) return;
        event.preventDefault();
        selectView("settings", true, link.dataset.settingsLink);
      });
    $("sync-turn-on").addEventListener("click", () => {
      state.syncRequested = true;
      renderSync();
      $("setting-timezone").focus();
    });
    $("sign-out").addEventListener("click", async () => {
      $("sign-out").disabled = true;
      try {
        await api("/api/v2/auth/logout", { method: "POST", body: "{}" });
        location.reload();
      } catch (error) {
        $("sign-out-status").textContent = error.message;
        $("sign-out").disabled = false;
      }
    });
    $("settings-page").addEventListener("input", updateDirtyLabels);
    $("settings-page").addEventListener("change", updateDirtyLabels);
    $("agent-guidance-fields").addEventListener("change", () => {
      state.agentFieldsDraft = [
        ...$("agent-guidance-fields").querySelectorAll("input:checked"),
      ].map((input) => input.value);
      updateDirtyLabels();
    });
    $("save-agent-guidance").addEventListener("click", saveAgentGuidance);
    $("agent-connect-check").addEventListener("click", loadAgentConnections);
    $("agent-connect-address").addEventListener("input", (event) => {
      state.connectAddress = event.target.value;
      localStorage.setItem("logInbox.agentAddress", state.connectAddress);
      renderAgentConnections();
    });
    const invalidatePreview = () => {
      state.settingsPreview = null;
      $("save-settings").disabled = true;
      $("settings-preview").hidden = true;
    };
    $("settings-form").addEventListener("input", invalidatePreview);
    $("settings-form").addEventListener("change", invalidatePreview);
    $("settings-form").addEventListener("submit", previewSettings);
    $("save-settings").addEventListener("click", () =>
      saving("settings-form", saveSettings),
    );
    $("automation-box").addEventListener("submit", (event) => {
      event.preventDefault();
      saving("automation-box", saveAutomation);
    });
    $("commit-migration").addEventListener("click", () =>
      saving("migration-box", commitMigration),
    );
  }
  return {
    bindEvents,
    loadWorkspaceSettings,
    loadAgentGuidance,
    recommendAgentField,
    loadAutomation,
    loadMigration,
    openSettings,
    requestSync: () => {
      state.syncRequested = true;
      renderSync();
    },
    get syncOn() {
      return Boolean(state.workspaceSettings?.active_profile);
    },
    prepare,
    showSection,
    hasChanges: () =>
      Object.keys(forms).some(dirty) ||
      agentGuidanceDirty() ||
      generationModels.hasChanges(),
    pageNotice,
    discard: () => {
      generationModels.discard();
      state.initialized = false;
    },
    get saving() {
      return state.saving || generationModels.saving;
    },
    get workspaceSettings() {
      return state.workspaceSettings;
    },
    get migration() {
      return state.migration;
    },
  };
}
