import { $, validDate } from "./daily-helpers.js";
import { setActive, setRailLabel } from "./shell.js";

// Settings sections are addressed as /settings?section=...; older names still work.
export const SECTIONS = ["agents", "draft", "sync", "overview", "account"];
const OLD_SECTIONS = {
  general: "agents",
  generation: "draft",
  preparation: "draft",
  destination: "sync",
  dashboard: "overview",
};
export const canonicalSection = (section) =>
  SECTIONS.includes(section) ? section : OLD_SECTIONS[section] || "agents";
const ROUTE_VIEWS = ["knowledge", "settings"];
const sectionLabels = {
  agents: "Agents",
  draft: "Daily draft",
  sync: "Markdown sync",
  overview: "Overview",
  account: "Account",
};
// Navigation owns history and dialog lifecycle, not Daily's form structure.
export function createNavigation({
  state,
  notice,
  loadDay,
  unsavedDayChanges,
  referenceNotes,
  getSettings,
  getDashboard,
}) {
  // Capture intent before boot canonicalizes an automatic day into the URL.
  state.dateExplicit =
    history.state?.route?.dateExplicit ??
    validDate(new URL(location.href).searchParams.get("date"));
  let navigationIndex = 0;
  let setupDefaultDay = null;

  let restoringHistory = false;
  let dailyPosition = null;

  const dialogBaselines = new WeakMap();

  const dialogOpeners = new WeakMap();

  function routeUrl(route) {
    if (route.view === "settings")
      return `/settings?section=${canonicalSection(route.section)}${location.hash}`;
    const params = new URLSearchParams();
    if (route.date) params.set("date", route.date);
    if (route.view === "knowledge") params.set("view", "knowledge");
    return `/?${params}${location.hash}`;
  }

  function currentRoute() {
    return {
      date: state.date,
      dateExplicit: state.dateExplicit,
      view: state.view,
      dialog: document.querySelector("dialog[open]")?.id || null,
      target: state.navigationTarget || null,
      section: state.view === "settings" ? state.settingsSection : null,
    };
  }

  function writeHistory(route, push, url = routeUrl(route)) {
    if (push) navigationIndex++;
    history[push ? "pushState" : "replaceState"](
      { logInboxIndex: navigationIndex, route },
      "",
      url,
    );
  }

  function dialogValues(dialog) {
    const values = [...dialog.querySelectorAll("input,textarea,select")].map(
      (input) => [input.id || input.name, input.value, input.checked],
    );
    values.push(...referenceNotes.dialogValues(dialog));
    return JSON.stringify(values);
  }

  function rememberDialog(dialog) {
    dialogBaselines.set(dialog, dialogValues(dialog));
  }

  function dialogHasChanges(dialog) {
    if (dialog.dataset.readonly === "true") return false;
    return (
      dialogBaselines.has(dialog) &&
      dialogBaselines.get(dialog) !== dialogValues(dialog)
    );
  }

  function navigationBusy() {
    return state.saving || state.pendingWrites > 0 || getSettings().saving;
  }

  function canLeave(route) {
    if (navigationBusy()) {
      (state.view === "settings" ? getSettings().pageNotice : notice)(
        "Please wait for the current save to finish.",
        true,
      );
      return false;
    }
    const leavingDay =
      route.date !== state.date ||
      (route.view === "daily" &&
        state.view === "daily" &&
        route.target?.kind === "draft" &&
        state.editingDraft);
    const changedDialog = [...document.querySelectorAll("dialog[open]")].some(
      (dialog) => dialog.id !== route.dialog && dialogHasChanges(dialog),
    );
    const leavingSettings =
      state.view === "settings" &&
      route.view !== "settings" &&
      getSettings().hasChanges();
    return (
      !(
        (leavingDay && unsavedDayChanges()) ||
        changedDialog ||
        leavingSettings
      ) || confirm("Discard unsaved changes and leave this view?")
    );
  }

  function updateSettingsContext() {
    $("settings-context").textContent =
      sectionLabels[state.settingsSection] || "Settings";
  }

  function showView(view) {
    state.view = ROUTE_VIEWS.includes(view) ? view : "daily";
    const knowledge = state.view === "knowledge";
    const settings = state.view === "settings";
    $("main-shell").hidden = settings;
    $("settings-page").hidden = !settings;
    $("settings-page").querySelector(".settings-layout").hidden =
      !state.authenticated;
    if (!state.authenticated) {
      $("settings-page-notice").hidden = true;
      $("settings-readonly").hidden = true;
    }
    $("rail-daily").hidden = settings;
    $("rail-settings").hidden = !settings;
    $("daily-panel").hidden = knowledge || settings;
    $("knowledge-panel").hidden = !knowledge;
    setActive(settings ? "settings" : knowledge ? "space" : "daily");
    document.title = `Log Inbox · ${settings ? "Settings" : knowledge ? "Reference notes" : "Daily"}`;
    setRailLabel(settings ? "Settings sections" : "Pick a day");
    getSettings().renderGuide();
  }

  function closeVisibleDialogs() {
    for (const dialog of document.querySelectorAll("dialog[open]")) {
      HTMLDialogElement.prototype.close.call(dialog);
    }
  }

  async function navigateRoute(
    route,
    { fromHistory = false, index = navigationIndex } = {},
  ) {
    if (route.view === "dashboard")
      route = { ...route, view: "settings", section: "overview" };
    const previousHistoryDate = route.date;
    route = {
      date:
        fromHistory && route.dateExplicit === false && setupDefaultDay
          ? setupDefaultDay
          : route.date || state.date,
      dateExplicit: route.dateExplicit ?? state.dateExplicit,
      view: ROUTE_VIEWS.includes(route.view) ? route.view : "daily",
      dialog: route.dialog || null,
      target: route.target || null,
      section:
        route.view === "settings" ? canonicalSection(route.section) : null,
    };
    if (route.date && !validDate(route.date)) return false;
    if (!canLeave(route)) {
      $("day").value = state.date;
      return false;
    }
    const previous = currentRoute();
    state.dateExplicit = route.dateExplicit;
    const changedDay = route.date !== state.date;
    if (previous.view === "daily" && route.view !== "daily")
      dailyPosition = {
        date: state.date,
        scroll: scrollY,
        focus: document.activeElement,
      };
    if (previous.view === "settings" && route.view !== "settings")
      getSettings().discard();
    state.navigationTarget = route.target;
    closeVisibleDialogs();
    if (changedDay) {
      state.editingDraft = false;
      state.date = route.date;
      $("day").value = route.date;
    }
    showView(route.view);
    if (route.view === "settings") {
      if (state.authenticated) getSettings().prepare();
      getSettings().showSection(route.section);
      route.section = state.settingsSection;
      updateSettingsContext();
    }
    if (
      state.authenticated &&
      route.view === "settings" &&
      state.settingsSection === "overview"
    )
      void getDashboard().load();
    if (fromHistory) {
      navigationIndex = index;
      if (previousHistoryDate !== route.date) writeHistory(route, false);
    } else if (JSON.stringify(previous) !== JSON.stringify(route))
      writeHistory(route, true);
    if (route.dialog) {
      const dialog = $(route.dialog);
      if (dialog instanceof HTMLDialogElement)
        HTMLDialogElement.prototype.showModal.call(dialog);
    } else if (previous.dialog) {
      dialogOpeners.get($(previous.dialog))?.focus();
    }
    const loaded =
      changedDay && state.authenticated
        ? await loadDay()
        : !state.loadingDay &&
          !state.dayLoadError &&
          state.data?.local_date === state.date;
    if (
      state.authenticated &&
      state.view === "knowledge" &&
      !referenceNotes.isLoaded() &&
      !referenceNotes.isLoading()
    )
      await referenceNotes.loadKnowledge();
    if (
      !route.dialog &&
      state.view === route.view &&
      state.date === route.date
    ) {
      const heading =
        route.view === "settings"
          ? $(
              previous.view === "settings"
                ? `settings-${route.section}-title`
                : "settings-title",
            )
          : route.view === "daily"
            ? $("day-title")
            : $("knowledge-panel").querySelector("h1");
      if (
        route.view === "daily" &&
        previous.view !== "daily" &&
        dailyPosition?.date === route.date
      ) {
        dailyPosition.focus?.focus({ preventScroll: true });
        scrollTo({ top: dailyPosition.scroll, behavior: "instant" });
      } else if (
        (!route.target || route.view !== "daily") &&
        (!previous.dialog || changedDay || previous.view !== route.view)
      ) {
        heading.tabIndex = -1;
        heading.focus({ preventScroll: true });
        if (route.view === "settings")
          scrollTo({ top: 0, behavior: "instant" });
      }
    }
    if (state.date === route.date && state.navigationTarget === route.target)
      dispatchEvent(
        new CustomEvent("daily:navigated", {
          detail: {
            ...route,
            loaded,
            restoreDaily:
              route.view === "daily" &&
              previous.view !== "daily" &&
              dailyPosition?.date === route.date,
          },
        }),
      );
    return (
      (loaded || route.view === "settings") &&
      state.date === route.date &&
      state.view === route.view
    );
  }

  async function selectDay(date, target = null) {
    return navigateRoute({ date, dateExplicit: true, view: "daily", target });
  }

  async function selectView(
    view,
    updateUrl = true,
    section = null,
    preserveUrl = false,
  ) {
    if (view === "dashboard") {
      view = "settings";
      section = "overview";
    }
    if (updateUrl)
      return navigateRoute({
        date: state.date,
        view,
        section,
        target: state.navigationTarget,
      });
    showView(view);
    if (view === "settings") {
      if (state.authenticated) getSettings().prepare();
      getSettings().showSection(section);
      $("settings-title").focus({ preventScroll: true });
      updateSettingsContext();
    }
    if (
      state.authenticated &&
      view === "settings" &&
      state.settingsSection === "overview"
    )
      void getDashboard().load();
    writeHistory(
      currentRoute(),
      false,
      preserveUrl ? location.href : undefined,
    );
    if (
      state.authenticated &&
      state.view === "knowledge" &&
      !referenceNotes.isLoaded() &&
      !referenceNotes.isLoading()
    )
      await referenceNotes.loadKnowledge();
    return true;
  }

  function openDialog(dialog) {
    if (dialog.open) return;
    dialogOpeners.set(dialog, document.activeElement);
    rememberDialog(dialog);
    HTMLDialogElement.prototype.showModal.call(dialog);
    writeHistory(currentRoute(), true);
  }

  function closeDialog(dialog, saved = false) {
    if (!dialog.open) return true;
    if (!saved && navigationBusy()) return false;
    if (
      !saved &&
      dialogHasChanges(dialog) &&
      !confirm("Discard unsaved changes and close?")
    )
      return false;
    if (
      dialog.dataset.readonly === "true" &&
      history.state?.route?.dialog === dialog.id
    ) {
      history.back();
      return true;
    }
    HTMLDialogElement.prototype.close.call(dialog);
    dialogOpeners.get(dialog)?.focus();
    if (history.state?.route?.dialog === dialog.id) {
      writeHistory(currentRoute(), false);
    }
    return true;
  }

  function useDefaultDay(date) {
    setupDefaultDay = date;
    if (state.dateExplicit) return;
    state.date = date;
    $("day").value = date;
    // Update the current place without adding a user navigation or losing intent.
    writeHistory(currentRoute(), false);
  }

  function installNavigation() {
    history.replaceState(
      { logInboxIndex: 0, route: currentRoute() },
      "",
      location.href,
    );
    $("back-to-daily").addEventListener("click", () => selectView("daily"));
    $("retry-day-load").addEventListener("click", () => loadDay());
    for (const dialog of document.querySelectorAll("dialog")) {
      dialog.addEventListener("cancel", (event) => {
        event.preventDefault();
        closeDialog(dialog);
      });
    }
    addEventListener("popstate", async (event) => {
      if (restoringHistory) {
        restoringHistory = false;
        return;
      }
      const index = event.state?.logInboxIndex ?? 0;
      const url = new URL(location.href);
      const route = event.state?.route || {
        date: url.searchParams.get("date") || state.date,
        dateExplicit: validDate(url.searchParams.get("date")),
        view:
          url.pathname === "/settings"
            ? "settings"
            : url.searchParams.get("view"),
        section: url.searchParams.get("section"),
      };
      const previousIndex = navigationIndex;
      const navigation = navigateRoute(route, { fromHistory: true, index });
      // Acceptance updates the index synchronously, before any network response.
      if (navigationIndex !== index) {
        restoringHistory = true;
        history.go(previousIndex - index);
      }
      await navigation;
    });
    addEventListener("beforeunload", (event) => {
      if (
        unsavedDayChanges() ||
        getSettings().hasChanges() ||
        [...document.querySelectorAll("dialog[open]")].some(dialogHasChanges) ||
        navigationBusy()
      ) {
        event.preventDefault();
        event.returnValue = "";
      }
    });
  }
  return {
    selectDay,
    selectView,
    openDialog,
    closeDialog,
    dialogHasChanges,
    navigationBusy,
    installNavigation,
    useDefaultDay,
  };
}
