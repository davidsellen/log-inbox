// The Daily rail: a light month calendar (a dot on days with activity or notes)
// and Recent days with counts. It only reads; choosing a day goes through
// selectDay, so unsaved edits are still guarded.
import { $, el } from "./daily-helpers.js";

const WEEKDAYS = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
const pad = (value) => String(value).padStart(2, "0");
const monthOf = (date) => date.slice(0, 7);

export function createDailyRail({ state, api, selectDay }) {
  let month = "";
  const cache = new Map();

  const longMonth = (value) =>
    new Date(`${value}-01T12:00:00`).toLocaleDateString(undefined, {
      month: "long",
      year: "numeric",
    });
  const shortDay = (date) =>
    new Date(`${date}T12:00:00`).toLocaleDateString(undefined, {
      weekday: "short",
      day: "numeric",
      month: "short",
    });

  async function loadMonth(value) {
    const known = cache.get(value);
    if (known && Date.now() - known.at < 30000) return;
    try {
      const data = await api(`/api/v2/daily-months/${value}`);
      cache.set(value, {
        at: Date.now(),
        days: new Map(
          (data.days || []).map((day) => [
            day.local_date,
            (day.event_count || 0) + (day.manual_entry_count || 0),
          ]),
        ),
      });
    } catch {
      cache.set(value, { at: Date.now(), days: new Map() });
    }
  }

  function shiftMonth(amount) {
    const base = new Date(`${month}-01T12:00:00`);
    base.setMonth(base.getMonth() + amount);
    month = `${base.getFullYear()}-${pad(base.getMonth() + 1)}`;
    void paint();
  }

  async function paint() {
    if (!state.date) return;
    if (!month) month = monthOf(state.date);
    await loadMonth(month);
    renderCalendar();
    renderRecent();
  }

  function renderCalendar() {
    $("cal-title").textContent = longMonth(month);
    const counts = cache.get(month)?.days || new Map();
    const first = new Date(`${month}-01T12:00:00`);
    const lead = (first.getDay() + 6) % 7;
    const days = new Date(
      first.getFullYear(),
      first.getMonth() + 1,
      0,
    ).getDate();
    const cells = WEEKDAYS.map((name) => el("span", "w", name));
    for (let index = 0; index < lead; index++) cells.push(el("span"));
    for (let day = 1; day <= days; day++) {
      const date = `${month}-${pad(day)}`;
      const button = el("button", "", String(day));
      button.type = "button";
      button.dataset.date = date;
      button.dataset.closeRail = "";
      button.setAttribute(
        "aria-label",
        new Date(`${date}T12:00:00`).toLocaleDateString(undefined, {
          day: "numeric",
          month: "long",
          year: "numeric",
        }),
      );
      if (counts.get(date)) button.classList.add("has");
      if (date === state.date) {
        button.classList.add("sel");
        button.setAttribute("aria-current", "date");
      }
      if (date === state.overview?.today) button.classList.add("today");
      cells.push(button);
    }
    $("cal-grid").replaceChildren(...cells);
  }

  function renderRecent() {
    const days = (state.overview?.days || []).slice(0, 7);
    $("recent-days").replaceChildren(
      ...days.map((day) => {
        const link = el("a", "it");
        link.href = `/?date=${day.local_date}`;
        link.dataset.date = day.local_date;
        if (day.local_date === state.date) link.classList.add("sel");
        const reports = day.event_count || 0;
        const notes = day.manual_entry_count || 0;
        link.append(
          shortDay(day.local_date),
          el(
            "span",
            "n",
            reports
              ? `${reports} report${reports === 1 ? "" : "s"}`
              : notes
                ? `${notes} note${notes === 1 ? "" : "s"}`
                : "",
          ),
        );
        return link;
      }),
    );
  }

  // Called after every render: follow the selected day's month.
  function update() {
    if (state.date && monthOf(state.date) !== month)
      month = monthOf(state.date);
    void paint();
  }

  function bind() {
    $("cal-prev").addEventListener("click", () => shiftMonth(-1));
    $("cal-next").addEventListener("click", () => shiftMonth(1));
    $("rail-daily").addEventListener("click", (event) => {
      const target = event.target.closest("[data-date]");
      if (!target || event.ctrlKey || event.metaKey || event.shiftKey) return;
      event.preventDefault();
      void selectDay(target.dataset.date);
    });
  }
  return { update, bind, invalidate: () => cache.clear() };
}
