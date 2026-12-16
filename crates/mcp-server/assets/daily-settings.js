import {
  $,
  el,
  action,
  isPlainLinkClick,
  preparationRunLabel,
} from "./daily-helpers.js";
import { setActive, setRailLabel } from "./shell.js";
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
  useDefaultDay,
}) {
  function savedAddress() {
    try {
      return localStorage.getItem("logInbox.agentAddress") || "";
    } catch {
      return "";
    }
  }
  const state = {
    workspaceSettings: null,
    automation: null,
    settingsPreview: null,
    migration: null,
    agentGuidance: null,
    agentFieldsDraft: [],
    agentConnections: null,
    connectAgent: "claude_code",
    connectAddress: savedAddress(),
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
    const on = Boolean(profile && profile.markdown_sync_enabled !== false);
    const reveal = on || state.syncRequested;
    $("sync-status").textContent = on ? "On" : "Off";
    $("sync-turn-on").hidden = reveal;
    $("settings-form").hidden = !reveal;
    $("sync-summary").hidden = !on;
    $("sync-folder").textContent = profile?.daily_root || "";
    $("sync-pattern").textContent = profile?.daily_pattern || "";
  }
  // Coaching state is browser-local. Examples are DOM-only and never enter an API payload.
  let guideStep = null;
  let guideScope = null;
  let guideResume = "connect";
  function readGuide() {
    try {
      return JSON.parse(localStorage.getItem(guideKey()));
    } catch {
      return null;
    }
  }
  function saveGuide() {
    try {
      localStorage.setItem(
        guideKey(),
        JSON.stringify({ step: guideStep, resume: guideResume }),
      );
    } catch {}
  }
  let guideError = "";
  let guideReport = null;
  let guideReportDate = null;
  let guideBusy = false;
  // A committed profile and a fully loaded page are separate outcomes. Recovery
  // only reads; an uncertain save response must never silently repeat the PUT.
  let setupRecovery = null;
  function settingsHaveChanges() {
    return (
      Object.keys(forms).some(dirty) ||
      agentGuidanceDirty() ||
      generationModels.hasChanges()
    );
  }
  function requireCleanSetupSettings() {
    if (settingsHaveChanges())
      throw new Error(
        "Save or discard your Settings edits before retrying setup loading. Your choices are unchanged.",
      );
  }
  async function finishLocalSetup() {
    requireCleanSetupSettings();
    await loadWorkspaceSettings();
    const profile = state.workspaceSettings.active_profile;
    if (!profile) {
      setupRecovery = null;
      guideStep = "setup";
      throw new Error(
        "No saved local setup was found. Check your choices and confirm again.",
      );
    }
    setupRecovery.saved = true;
    if (!state.workspaceSettings.binding_matches)
      throw new Error(
        "The mounted workspace changed. Review workspace binding in Markdown sync settings.",
      );
    if (hasPendingChanges())
      throw new Error(
        "Save or discard your Daily edits before retrying setup loading. Your draft is unchanged.",
      );
    await loadAutomation();
    await loadAgentGuidance({ required: true });
    app.overview = await api("/api/v2/daily/overview");
    await loadMigration();
    // The owner may have started editing while the setup reads were pending.
    if (hasPendingChanges())
      throw new Error(
        "Save or discard your Daily edits before retrying setup loading. Your draft is unchanged.",
      );
    requireCleanSetupSettings();
    useDefaultDay(app.overview.today);
    if (!(await loadDay()))
      throw new Error(
        "Daily could not load. Check the service connection and try again.",
      );
    requireCleanSetupSettings();
    setupRecovery = null;
    state.initialized = false;
    setGuide("connect");
    prepare();
  }
  function setupRecoveryMessage() {
    return `${setupRecovery.saved ? "Local setup is saved, but couldn’t finish loading." : "Couldn’t confirm whether local setup was saved."} ${setupRecovery.error || ""} Retry loading setup checks the saved profile and reloads the page data without saving again.`;
  }
  async function retryLocalSetup() {
    if (guideBusy || !app.csrf || !setupRecovery) return;
    guideBusy = true;
    renderGuide();
    try {
      await finishLocalSetup();
    } catch (error) {
      if (setupRecovery) setupRecovery.error = error.message;
      else guideError = error.message;
    } finally {
      guideBusy = false;
      renderGuide();
    }
  }
  function renderSetupRecovery() {
    let notice = $("local-setup-recovery");
    if (!notice) {
      notice = el("div", "notice error");
      notice.id = "local-setup-recovery";
      notice.setAttribute("role", "alert");
      $("daily-panel").insertBefore(
        notice,
        $("daily-panel").querySelector(".date-nav"),
      );
    }
    notice.hidden = !app.authenticated || !setupRecovery;
    if (!notice.hidden)
      notice.replaceChildren(
        el("p", "", setupRecoveryMessage()),
        action("Retry loading setup", retryLocalSetup, {
          primary: true,
          disabled: guideBusy || !app.csrf,
        }),
      );
  }
  const guideKey = () =>
    `logInbox.firstRun.${state.workspaceSettings?.active_profile?.id || "new"}`;
  function setGuide(step) {
    if (step === "closed" && guideStep !== "closed") guideResume = guideStep;
    guideStep = step;
    saveGuide();
    guideError = "";
    renderGuide();
  }
  function guideButton(label, fn, primary = false) {
    return action(label, fn, {
      primary,
      disabled: guideBusy || !app.csrf || Boolean(setupRecovery),
    });
  }
  function renderGuide() {
    renderSetupRecovery();
    const root = $("first-run-guide");
    const connection = $("agent-connect");
    $("agent-connect-home").after(connection);
    const resume = $("resume-first-run");
    const profile = state.workspaceSettings?.active_profile;
    if (!app.authenticated || !state.workspaceSettings) {
      guideStep = null;
      guideScope = null;
      guideReport = null;
      guideReportDate = null;
      setupRecovery = null;
      root.hidden = true;
      resume.hidden = true;
      $("onboarding-page").hidden = true;
      document.body.classList.remove(
        "onboarding-visible",
        "onboarding-setup-active",
      );
      return;
    }
    const scope = `${profile?.id || "new"}|${profile?.root_binding || ""}`;
    if (guideScope !== scope) {
      guideStep = null;
      guideScope = scope;
      guideReport = null;
      guideReportDate = null;
      guideError = "";
    }
    const mismatch = profile && !state.workspaceSettings.binding_matches;
    resume.hidden = !app.authenticated || Boolean(mismatch);
    if (guideStep === null) {
      const saved = readGuide();
      guideResume = saved?.resume || "connect";
      guideStep =
        (saved?.step === "real" ? "connect" : saved?.step) ||
        (!profile || profile.markdown_sync_enabled === false
          ? !profile
            ? "setup"
            : "connect"
          : "closed");
    }
    if (setupRecovery && profile && guideStep !== "closed")
      guideStep = "connect";
    root.hidden =
      !app.authenticated || Boolean(mismatch) || guideStep === "closed";
    const examples =
      !root.hidden &&
      app.view === "settings" &&
      app.settingsSection === "agents" &&
      ["daily", "space", "draft", "result"].includes(guideStep);
    const real =
      !root.hidden &&
      app.view === "daily" &&
      guideStep === "real" &&
      app.date === guideReportDate &&
      app.data?.automated_evidence?.events?.some(
        (event) => event.id === guideReport?.id,
      );
    const page = $("onboarding-page");
    page.hidden = !examples;
    document.body.classList.toggle(
      "onboarding-setup-active",
      !root.hidden &&
        guideStep === "setup" &&
        app.view === "settings" &&
        app.settingsSection === "agents",
    );
    if (examples) {
      page.append(root);
      $("settings-page").hidden = true;
      $("main-shell").hidden = true;
      $("rail-settings").hidden = true;
      $("rail-daily").hidden = guideStep === "space";
      $("onboarding-space-rail").hidden = guideStep !== "space";
      setActive(guideStep === "space" ? "space" : "daily");
      setRailLabel(guideStep === "space" ? "Example pages" : "Pick a day");
      const heading = el("h1", "", guideStep === "space" ? "Space" : "Daily");
      const context = el(
        "p",
        "subtle",
        guideStep === "space"
          ? "Your products, features and the work behind them."
          : "Your notes, a draft summary and today’s activity.",
      );
      page.replaceChildren(heading, context, root);
    } else {
      $("settings-page").hidden = app.view !== "settings";
      $("main-shell").hidden = app.view === "settings";
      $("rail-settings").hidden = app.view !== "settings";
      $("rail-daily").hidden = app.view === "settings";
      $("onboarding-space-rail").hidden = true;
      setActive(
        app.view === "settings"
          ? "settings"
          : app.view === "knowledge"
            ? "space"
            : "daily",
      );
      setRailLabel(
        app.view === "settings" ? "Settings sections" : "Pick a day",
      );
      if (real)
        $("daily-panel").insertBefore(
          root,
          $("daily-panel").querySelector(".date-nav"),
        );
      else $("onboarding-agent-guide").append(root);
      root.hidden ||=
        (guideStep === "real" && !real) ||
        (!(app.view === "settings" && app.settingsSection === "agents") &&
          !real);
    }
    document.body.classList.toggle("onboarding-visible", !root.hidden);
    if (!root.hidden && !profile) $("settings-page-notice").hidden = true;
    if (root.hidden) return;
    const titles = {
      real: "This is your agent’s actual report.",
      setup: "Your day starts here.",
      connect: guideReport
        ? "Your first report is here."
        : "Let your agent bring the activity.",
      daily: "One day, with the evidence beside it.",
      space: "Work finds a home in Space.",
      draft: "Choose how to make your first draft.",
      result: "Your first draft is ready to review.",
    };
    const n =
      guideStep === "setup"
        ? 0
        : guideStep === "connect"
          ? 1
          : ["daily", "space"].includes(guideStep)
            ? 2
            : 3;
    const head = el("div", "onboarding-head");
    const dots = el("span", "onboarding-dots");
    for (let i = 0; i < 4; i++) dots.append(el("span", i <= n ? "on" : ""));
    head.append(
      dots,
      el(
        "span",
        "subtle",
        `${n + 1} of 4 · ${["Local setup", "Agent reports", "Find your way", "First draft"][n]}`,
      ),
      action("Skip guide", () => setGuide("closed")),
    );
    root.replaceChildren(head, el("h2", "", titles[guideStep]));
    if (guideError || setupRecovery) {
      const error = el(
        "p",
        "notice error",
        setupRecovery ? setupRecoveryMessage() : guideError,
      );
      error.setAttribute("role", "alert");
      root.append(error);
    }
    const actions = el("div", "actions");
    if (setupRecovery)
      actions.append(
        action("Retry loading setup", retryLocalSetup, {
          primary: true,
          disabled: guideBusy || !app.csrf,
        }),
      );
    if (guideStep === "setup") {
      root.append(
        el(
          "p",
          "onboarding-lead",
          "Collect the work your agents do, find it in Space, and make a Daily draft you can review.",
        ),
      );
      const form = el("form", "onboarding-setup");
      const label = el("label", "field", "Timezone");
      const input = el("input");
      input.id = "onboarding-timezone";
      input.required = true;
      input.value =
        state.localTimezone ||
        Intl.DateTimeFormat().resolvedOptions().timeZone ||
        "UTC";
      input.addEventListener("input", () => {
        state.localTimezone = input.value;
      });
      label.append(
        input,
        el(
          "span",
          "subtle",
          "Suggested from this browser. Check it before saving.",
        ),
      );
      const confirm = el(
        "button",
        "primary",
        guideBusy ? "Saving…" : "Confirm local setup",
      );
      confirm.type = "submit";
      confirm.disabled = guideBusy || !app.csrf || Boolean(setupRecovery);
      form.append(
        label,
        el("h3", "onboarding-choice", "Default local workspace"),
        el("p", "", "Keep your activity and pages in Log Inbox."),
        el(
          "p",
          "subtle",
          "A personal Markdown folder is optional. Leave Markdown sync off to start; connect a folder later in Settings.",
        ),
        confirm,
        el(
          "p",
          "subtle",
          "Saves your timezone and local profile. No Markdown files are created. You can skip the guide, but Daily still needs this confirmed setup before it can open.",
        ),
      );
      form.addEventListener("submit", async (event) => {
        event.preventDefault();
        if (guideBusy || !app.csrf || setupRecovery) return;
        state.localTimezone = input.value;
        guideBusy = true;
        guideError = "";
        renderGuide();
        try {
          const preview = await api("/api/v2/settings/workspace/preview", {
            method: "POST",
            body: JSON.stringify({
              timezone: state.localTimezone,
              daily_root: "Work Log",
              daily_pattern:
                "{year}/{month_name}/Daily log {month_name} {day}.md",
              template_path: null,
              link_style: "markdown",
              markdown_sync_enabled: false,
            }),
          });
          setupRecovery = { saved: false, error: "" };
          await api("/api/v2/settings/workspace", {
            method: "PUT",
            body: JSON.stringify({
              settings: preview.settings,
              preview_digest: preview.preview_digest,
              expected_profile_id: null,
              expected_updated_at: null,
            }),
          });
          setupRecovery.saved = true;
          await finishLocalSetup();
        } catch (error) {
          if (setupRecovery) {
            try {
              await loadWorkspaceSettings();
              if (state.workspaceSettings.active_profile)
                setupRecovery.saved = true;
              else setupRecovery = null;
            } catch {
              /* The save outcome is still uncertain. Retry only reads. */
            }
          }
          if (setupRecovery) setupRecovery.error = error.message;
          else
            guideError = `Couldn’t save local setup. Your choices are still here. ${error.message}`;
        } finally {
          guideBusy = false;
          renderGuide();
        }
      });
      const choice = form.querySelector(".onboarding-choice");
      if (choice) choice.append(el("span", "onboarding-badge", "Recommended"));
      const split = el("div", "onboarding-split");
      const routine = el("aside", "onboarding-routine");
      routine.append(
        el("h3", "", "A small daily routine"),
        el("p", "", "1. Your agent reports its work."),
        el("p", "", "2. You add anything it missed."),
        el("p", "", "3. You review a draft of the day."),
      );
      split.append(form, routine);
      root.append(split);
    } else if (guideStep === "real") {
      root.append(
        el(
          "p",
          "onboarding-lead",
          `The report is saved under ${app.date} in ${profile.timezone}. Check its source below before preparing your first draft.`,
        ),
      );
      actions.append(
        guideButton(
          "Continue to draft options",
          () => {
            $("generate").focus();
            $("draft-card").scrollIntoView({
              block: "start",
              behavior: "smooth",
            });
            setGuide("closed");
          },
          true,
        ),
      );
    } else if (guideStep === "connect") {
      root.append(
        el(
          "p",
          "onboarding-lead",
          "Connect an agent once using the instructions below, restart it, then run a normal task. Installing the connection alone doesn’t send a report.",
        ),
      );
      root.append(
        el(
          "p",
          "subtle",
          "Use your existing ingest credential in the agent’s environment. This guide never creates or displays a key. Only reports your agent sends appear here; old chats and repository history aren’t imported.",
        ),
      );
      root.append(connection);
      const status = el(
        "p",
        "notice",
        guideReport
          ? `Report received · ${new Date(guideReport.received_at).toLocaleString()} · Source · ${guideReport.source}`
          : "No reports received yet. You can continue without an agent and add your own Daily notes.",
      );
      status.setAttribute("role", "status");
      root.append(status);
      if (guideReport) root.append(el("p", "", guideReport.message));
      actions.append(
        guideButton(
          guideReport ? "Check for more reports" : "Check for reports",
          async () => {
            guideBusy = true;
            guideError = "";
            renderGuide();
            try {
              const data = await api("/api/v2/settings/agent-connections");
              state.agentConnections = data;
              renderAgentConnections();
              guideReport =
                data.latest_report?.id &&
                data.latest_report?.source &&
                Number.isFinite(Date.parse(data.latest_report.timestamp))
                  ? data.latest_report
                  : null;
            } catch (error) {
              guideError = `Couldn’t check for reports. Keep your agent setup and try again when the service is available. ${error.message}`;
            } finally {
              guideBusy = false;
              renderGuide();
            }
          },
          !guideReport,
        ),
      );
      if (guideReport) {
        const zone = profile?.timezone || "UTC";
        const parts = new Intl.DateTimeFormat("en-CA", {
          timeZone: zone,
          year: "numeric",
          month: "2-digit",
          day: "2-digit",
        }).formatToParts(new Date(guideReport.timestamp));
        const value = (type) => parts.find((x) => x.type === type).value;
        const date = `${value("year")}-${value("month")}-${value("day")}`;
        actions.append(
          guideButton(
            "See the day →",
            async () => {
              if (hasPendingChanges()) {
                guideError =
                  "Save or discard your Daily edits before opening the report. Your draft is unchanged.";
                renderGuide();
                return;
              }
              if (await selectDay(date)) {
                if (!hasPendingChanges()) await loadDay();
                guideReportDate = date;
                setGuide("real");
              }
            },
            true,
          ),
        );
      }
      actions.append(
        guideButton("Explore with an example", () => setGuide("daily")),
      );
      root.append(
        el(
          "p",
          "subtle",
          "No report arriving? Check the address and LOG_INBOX_API_KEY in the agent’s environment, restart the agent, and confirm the task used log_activity with the reporting rules.",
        ),
      );
    } else {
      const sample = el(
        "p",
        "notice onboarding-example",
        "Example activity · For this tour only. It won’t be added to your history, Space or time report.",
      );
      root.append(sample);
      if (["daily", "space"].includes(guideStep)) {
        root.append(
          el(
            "p",
            "onboarding-lead",
            guideStep === "space"
              ? "Reports that name a product or feature appear together in Space. You can edit pages and tidy the tree without rewriting original reports."
              : "Add your own notes, see what your agent reported, then make a draft. The original reports stay available to check.",
          ),
        );
        const card = el("section", "card onboarding-sample");
        card.append(
          el(
            "h3",
            "",
            guideStep === "space"
              ? "Space example · Log Inbox / Search"
              : "Daily example · Today’s activity",
          ),
          el("p", "subtle", "10:42 · codex/example-host"),
          el("h3", "", "Keyboard navigation added"),
          el(
            "p",
            "",
            "Search results now support arrow keys. Focused tests passed. Browser checks pending.",
          ),
        );
        const cols = el("div", "onboarding-columns");
        const companion = el("section", "card onboarding-sample");
        if (guideStep === "daily") {
          companion.append(
            el("h3", "", "My notes"),
            el("p", "subtle", "Your own notes stay as you wrote them."),
            el("p", "onboarding-note", "Add a note…"),
            el("h3", "", "Daily draft"),
            el(
              "p",
              "subtle",
              "Turn your notes and agent reports into a reviewable summary.",
            ),
            guideButton("Create example draft", () => setGuide("draft")),
          );
          cols.append(companion, card);
        } else {
          companion.append(
            el("h3", "", "Details"),
            el("p", "subtle", "Product · Log Inbox"),
            el("p", "subtle", "Feature · Search"),
            el("p", "subtle", "Source · Agent report"),
            el(
              "p",
              "",
              "Pages and history live in Log Inbox. A notes folder is optional.",
            ),
          );
          cols.append(card, companion);
        }
        root.append(cols);
        actions.append(
          guideButton(
            guideStep === "space"
              ? "← See the day example"
              : "Open in Space example →",
            () => setGuide(guideStep === "space" ? "daily" : "space"),
          ),
          guideButton("Try a first draft", () => setGuide("draft"), true),
        );
      } else {
        root.append(
          el(
            "p",
            "onboarding-lead",
            guideStep === "result"
              ? "Check the wording against the original report before sharing a draft."
              : "Start with an Activity list: it uses source reports directly with no model or external request. An AI summary needs a configured model and your review.",
          ),
        );
        const card = el("section", "card onboarding-sample");
        card.append(
          el(
            "h3",
            "",
            guideStep === "result"
              ? "Daily draft example · Activity list"
              : "Source for this example",
          ),
          el("p", "subtle", "Log Inbox · Search · codex/example-host"),
          el(
            "p",
            "",
            "Search results now support arrow keys. Focused tests passed. Browser checks pending.",
          ),
        );
        if (guideStep === "result")
          card.append(
            el(
              "p",
              "subtle",
              "Prepared from 1 example report · No model used · Nothing saved or copied.",
            ),
          );
        if (guideStep === "result")
          card.append(
            action("Copy example draft", (event) => {
              event.currentTarget.textContent = "Example only — nothing copied";
            }),
          );
        root.append(card);
        root.append(
          el(
            "p",
            "subtle",
            "Configure a model in Settings → Daily draft. If an AI attempt fails, Daily keeps the previous draft and offers retry or an Activity list. External providers require explicit consent before report text is sent.",
          ),
        );
        actions.append(
          action("Open Daily draft settings →", () => openSettings("draft")),
        );
        if (guideStep === "draft")
          actions.append(
            guideButton("Create example draft", () => setGuide("result"), true),
          );
        else
          actions.append(
            guideButton("Finish guide", () => setGuide("closed"), true),
          );
        root.append(
          el(
            "p",
            "subtle",
            "Without Markdown sync, use Copy summary, Download Markdown or Mark as reviewed in Daily. With sync on, only Confirm Apply writes the reviewed change to a file.",
          ),
        );
      }
      const links = el("p", "subtle");
      const daily = el("a", "", "Open your real Daily →");
      daily.href = "/";
      const space = el("a", "", "Open in Space →");
      space.href = "/space";
      links.append(daily, document.createTextNode(" · "), space);
      root.append(links);
    }
    root.append(actions);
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
  async function loadAgentGuidance({ required = false } = {}) {
    if (required) await loadAgentConnections({ required: true });
    else void loadAgentConnections();
    try {
      const guidance = await api("/api/v2/settings/agent-guidance");
      if (required) requireCleanSetupSettings();
      state.agentGuidance = guidance;
      state.agentFieldsDraft = [...state.agentGuidance.fields];
      renderAgentGuidance();
    } catch (error) {
      if (required && settingsHaveChanges()) throw error;
      $("agent-guidance-coverage").textContent =
        `Agent metadata guidance is unavailable: ${error.message}`;
      $("save-agent-guidance").disabled = true;
      if (required) throw error;
    }
  }
  async function loadAgentConnections({ required = false } = {}) {
    $("agent-connect-status").textContent = "Checking…";
    try {
      state.agentConnections = await api("/api/v2/settings/agent-connections");
    } catch (error) {
      state.agentConnections = null;
      $("agent-connect-status").textContent =
        `Setup steps are unavailable: ${error.message}`;
      if (required) throw error;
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
        state.workspaceSettings.active_profile.markdown_sync_enabled !==
          false &&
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
    renderGuide();
    updateDirtyLabels();
  }
  async function loadWorkspaceSettings() {
    state.workspaceSettings = await api("/api/v2/settings/workspace");
    if (!state.workspaceSettings.active_profile) state.connectAgent = "codex";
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
      !profile ? "Confirm your local setup in Agents to open Daily." : "",
    );
    renderGuide();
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
      markdown_sync_enabled: true,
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
    $("resume-first-run").addEventListener("click", () =>
      setGuide(
        state.workspaceSettings?.active_profile
          ? guideResume === "setup" || guideResume === "real"
            ? "connect"
            : guideResume
          : "setup",
      ),
    );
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
      try {
        localStorage.setItem("logInbox.agentAddress", state.connectAddress);
      } catch {}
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
    renderGuide,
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
      return Boolean(
        state.workspaceSettings?.active_profile &&
        state.workspaceSettings.active_profile.markdown_sync_enabled !== false,
      );
    },
    prepare,
    showSection,
    hasChanges: settingsHaveChanges,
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
