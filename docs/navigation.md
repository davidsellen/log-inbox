# Navigation standard

How every Log Inbox page is framed and how you move between them. The shared
code is `assets/shell.css` and `assets/shell.js`; Daily, Space, Time report,
Settings and the Glossary all use it. Words used in the app are in the
[glossary](glossary.md).

## Frame

1. **One header on every page.** `Log Inbox` (brand, goes to Daily) on the left;
   `Daily`, `Space` and `Time report` next to it; `⚙ Settings` on the right.
   Items are real links in `<nav aria-label="Pages">`, are never hidden (not
   even when signed out), and the current page carries `aria-current="page"`
   and a 2px green underline. The Dashboard is not a header item.
2. **One full-height left rail.** 256px wide, light, sticky below the header
   with its own scroll, and its footer group pinned to the bottom. What the rail
   holds depends on the page (rule 8) but never changes its place or width.
3. **Content sits left-aligned beside the rail**, not centred. Where the
   content is 880px wide or more, a page may use two columns (Daily: notes and
   draft, then Activity; Space: the page, then Linked from and Details).
4. **Below 960px the rail becomes a drawer** opened with a ☰ button in the
   header, with a scrim; Esc, the scrim and choosing an item close it.
5. **One shared footer:** "What do these words mean? · Keys · ● Last agent
   report N min ago". Keys opens a small popover listing the four keys. The
   time comes from `GET /api/v2/activity/latest`; it is left out, not faked,
   when it cannot be read. No page adds its own footer.

## Page header

6. **Each page has an `h1` and one muted context line**, and at most one main
   action, in its own words:
   - Space: **✎ Edit page**, plus a **⋯** menu with Rename, Move to…,
     Merge into…, History and Remove….
   - Daily: no button; the main action is the **note line** (type, Enter).
   - Time report: **Export** (Copy, Download CSV).
   - Settings and Glossary: none.
7. **Secondary controls sit directly under the header**: Daily's date stepper,
   Time report's week stepper with Days | Week.

## Rails

8. **Rail content per page.**
   - Daily: a month calendar (a dot on days with activity or notes), then
     Recent days with counts. Footer: Daily draft settings, glossary.
   - Space: **+ New page**, then **Tidy** with a count badge on its own row,
     then the filter, then the tree and **From agents**. Footer group:
     Import pages, Recently removed (count), Reference notes (older) and a
     quieter Start over….
   - Time report: the last six weeks with hours, then **Show** (All plus each
     product).
   - Settings: Agents, Daily draft, Markdown sync, Overview, Account.
   - Glossary: an A to Z index and the list of words.

## Words

9. **"Note" only on Daily** (My notes, the note line). **"Page" only in
   Space.** The optional folder feature is called **Markdown sync**, and
   bringing pages in from it is **Import pages**, never "Bring in notes".
10. **Fixed jump wording:** "Open in Space", "On your time report",
    "See the day". Nothing else is used for these links.

## URLs and history

11. **Every view has an address.** `/?date=YYYY-MM-DD`,
    `/space?node=ID`, `/time-report?week=YYYY-Www&view=days|week&space=slug`
    (or `from=&to=` for a custom period), `/settings?section=agents|draft|sync|overview|account`,
    `/glossary#term`. A bare `/` is today and a bare `/time-report` is this
    week; the date is carried only through the link itself.
12. **Places push, toggles replace.** Choosing a different date, week, page or
    section uses `pushState`; filters and toggles (Days/Week, the Show filter)
    use `replaceState`. **Back works everywhere** and returns to the previous
    place inside the app.
13. **Old addresses redirect.** `/?view=settings&section=…` and
    `/?view=dashboard` go to `/settings?section=…`. Reference notes stay at
    `/?view=knowledge`, reached from Space's rail footer.

## Keys

14. **Four keys**, listed in the footer Keys popover and the Glossary:
    `n` focuses the note line (from another page it opens Daily and focuses
    it), `/` focuses the page search or filter, `[` and `]` step to the
    previous or next day (Daily) or week (Time report).
15. **Keys are ignored** while typing in a field, when a modifier is held, and
    while a dialog is open.

## Notices

16. **One notice component under the header, same wording on every page.**
    - Signed out: "You're signed out." with an inline sign-in; you stay on the
      same URL.
    - Offline: "Can't reach Log Inbox. Nothing is lost; your typing is kept.
      [Try again]".
    - Locked: a "Locked" pill in the header plus "Changes are locked. You can
      read everything; unlock to add notes or edit pages. [Unlock]".
    - Loading: "Loading…". Empty states are one sentence and one action.
17. **Markdown sync is optional.** It is on only when a destination is already
    configured; then Settings shows the folder and the daily file template.
    Without it, Daily hides Apply and makes **Mark as reviewed** the main
    draft action. **Copy summary** and **Download Markdown** work in either
    mode. With sync on, **Review & save** stays available after review.
