# Log Inbox glossary

Plain-language terms as the UI shows them. Terms marked "(coming)" are planned, not built yet.
Pages: Daily (`/`), Space (`/space`), Time report (`/time-report`), Settings (`/settings`). How they fit together, and the keys, are in the navigation standard (`docs/navigation.md`).

## Agents and events

**Event**
One short report saved by Log Inbox: a message, a time, a source and some details. Events are never rewritten.
Where you see it: Daily > Today's activity; Time report (the hours are worked out from events).

**Agent report**
An event sent by a coding agent (Claude Code, Codex and so on) about work it did. It carries details such as product, repository and work item.
Where you see it: Daily > Today's activity; Space > Recent work; Settings > Agents > Connect an agent.

**Your entry (owner/manual)**
Something you typed yourself instead of an agent. It is stored as an event too, and marked as yours.
Where you see it: Daily > My notes; Time report > Quick add and rows tagged "added by you" or "your entry".

**Source**
The tool or agent that sent an event, such as a connected agent type. Settings shows when each last reported.
Where you see it: Settings > Agents > Connected activity sources; Daily > Today's activity (search matches source).

**Session**
One run of an agent. Start and stop signals from a session are folded into a single group, and the Time report counts time between events of the same session.
Where you see it: Daily > Today's activity; Time report (row estimates).

**Work item**
The task or ticket an agent reports on, shown as `#id` after the project name.
Where you see it: Time report rows (for example "Project #123").

**Outcome**
The result of the work, one of the fact fields of a draft (with Decision, Trade-off, Validation, Blocker, Follow-up). Empty fields are left out.
Where you see it: Daily > Daily draft.

## Space

**Space**
One tree of your products and their features, with a page for each. Agent reports are matched to it when you read them, so the tree can be tidied without changing any event.
Where you see it: Space page (header link "Space").

**Product**
A top-level page for something you build. Agent reports that name a product by name or alias land here.
Where you see it: Space > tree; Time report > Quick add (type `[` to pick one).

**Feature**
A page inside a product, for one part of it (a module, repository or similar).
Where you see it: Space > tree, under a product.

**Group (Products/Engineering)**
A folder-level heading brought in from your notes folder (by default the "03 Products" and "02 Engineering" folders). Groups hold products but have no page of their own.
Where you see it: Space > tree, top level.

**Page (written / imported / from agents)**
A node in the tree. Written pages you typed in Space. Imported pages came from your notes folder. Pages "from agents" only grew from agent reports.
Where you see it: Space > tree and page editor.

**From agents**
Pages that exist only because agents reported on them. They wait under "From agents" and become written pages once you edit or move them.
Where you see it: Space > tree ("From agents"), the "from agents" tag on a page.

**Alias**
An old or alternative name that still points to a page, so agents using it do not create a duplicate. Renaming, merging and folding keep the old name as an alias.
Where you see it: Space > Rename, Merge into... (no separate list; it works behind the scenes).

**Tidy (Merge, Move, Fold, Rename)**
Undoable clean-ups of the tree. Merge joins a page into another. Move puts it under a new parent. Fold folds a feature into its parent, which keeps its history and hours. Rename changes the name.
Where you see it: Space > page menu (Move to..., Merge into..., Rename, Remove...); toast with Undo after each.

**"to tidy" suggestions**
Suggested merges and moves, for example an agent page with the same name as a written page. Nothing changes until you choose; "Not the same" dismisses one.
Where you see it: Space > "Tidy" row with a count badge, the To tidy list, and a note on the page.

**Remove (Hide this page, Ignore from agents)**
Remove... takes noise out of the tree. Hide this page hides it and everything inside, keeping text and time. Ignore from agents (agent pages only) also stops later agent reports from bringing it back. Time still counts under the page above, or Other.
Where you see it: Space > page menu > Remove... dialog.

**Recently removed**
The list of hidden pages, each with Restore.
Where you see it: Space > rail footer > Recently removed.

**Start over (coming)**
Planned way to reset Space and rebuild it. Not in the app yet.
Where you see it: nowhere yet.

**History (versions)**
Earlier versions of a page's text, kept when you save or import. You can restore one.
Where you see it: Space > page editor > History > Earlier versions > Restore.

## Daily

**Daily**
The page for one day: your notes, a draft summary and the day's activity. It is the home page.
Where you see it: Daily page (header "Daily"), with the month calendar and Recent days in the rail, and Today, Previous/Next and Search history.

**My notes**
Notes you add to a day with "Add a note". They are saved at once and never rewritten by the model.
Where you see it: Daily > My notes.

**Today's activity**
The agent reports for the selected day, in a scrollable panel with search. Collapsed by default.
Where you see it: Daily > Today's activity.

**Daily draft (the summary)**
A review copy of the day, made with Create draft (AI summary or Activity list). Nothing is written to your daily note until you review and confirm.
Where you see it: Daily > Daily draft; options under Draft options.

**Citation coverage**
Daily checks whether the saved recap cites the required reports from up to ten recent workstreams. Complete citation coverage means all required reports are cited. Partial citation coverage means some are missing. Choose Inspect reports not cited to read them. Citation coverage unknown means Daily cannot verify the saved evidence. Always check the claims before using the recap.
Where you see it: Daily > Daily draft and the Apply preview.

**Revision**
One saved version of a draft. Editing or regenerating makes a new revision; old ones are never changed.
Where you see it: Daily > Daily draft (for example "Generated without reference notes").

**New updates**
Agent reports that arrived after the day's summary was made. Your own notes never count. The day shows "N new updates" and appears under Needs attention until you add or skip them.
Where you see it: Daily > Daily draft (top row and Review button); Needs attention.

**Skip (an update)**
Leaves a new update out of the summary so the day stops asking about it. Nothing is deleted, the summary stays as it is, and skips stay skipped when the draft is rebuilt. Undo brings it back. (Formerly "Leave for later".)
Where you see it: Daily > Review N new updates (step 1, untick or Skip all); Activity > Choose what to include > Skip.

**Mark as reviewed**
Confirms the saved version of the summary in Log Inbox without changing a file. A new revision needs its own review. Time report prefers the last reviewed summary and keeps your edited descriptions and hours.
Where you see it: Daily > Daily draft.

**Copy summary / Download Markdown**
Copies the saved summary to the clipboard or downloads it as a Markdown file. Preview Markdown shows the same text. These actions leave the review status and your connected notes folder unchanged.
Where you see it: Daily > Daily draft.

**Apply (only with a notes folder)**
Review & save shows the destination and the exact change to the part of the note managed by Log Inbox. Confirm Apply writes that change. A successful Apply also marks that revision as reviewed.
Where you see it: Daily > Review & save > Apply to Markdown dialog and Settings > Markdown sync.

**Context used / Reference notes (legacy, now part of Space)**
Older Daily feature that linked names to notes and showed which notes a draft used. Space now holds this knowledge. The old screens (Reference notes, Context used) still exist in Daily/Settings.
Where you see it: Daily > Context used; Space > rail footer > "Reference notes (older)".

## Time report

**Time report**
Hours per day or week, grouped by Space page, ready for a time sheet. Your changes never alter the activity.
Where you see it: Time report page.

**Estimate**
Hours worked out from the gaps between an agent's updates in a session (long gaps are ignored). It is a lower bound: meetings and unreported work are not counted.
Where you see it: Time report > each row ("estimate", "est. N h"; "Use estimated hours" restores it).

**Edited**
A row where you changed the hours or description. Shown as "edited by you".
Where you see it: Time report > row label.

**Added by you**
A row made from a Quick add entry. It can be undone.
Where you see it: Time report > row label "added by you".

**Agents active**
How long agents were active that day, compared with what you reported. For example "Reported 6 h · agents active about 5 h".
Where you see it: Time report > day heading.

**Other**
Where time lands when an event names no known product. It also receives the time of removed pages.
Where you see it: Time report (project column); Space > Remove dialog.

**Quick add**
A one-line way to add missing time, such as `[Sweet CRM > Onboarding] customer call 45m`, with an optional day word. It is saved as an event and counted.
Where you see it: Time report > Quick add card.

**Week view**
A grid of one week, Monday to Sunday: one row per Space page, with a Total column and a Total row. A cell with one entry can be edited in place; a cell with several jumps to that day in Days view. A bar shows how much of the 40 hour week is reported.
Where you see it: Time report > Week.

**Totals**
Sums of hours per day and for the chosen period.
Where you see it: Time report > day totals and the Total row.

## Notes folder

**Notes folder (vault)**
The folder of Markdown notes you connect. Daily writes to it, and Space reads from it. Space says "No notes folder connected" if none is set.
Where you see it: Space > rail footer; Settings > Markdown sync.

**Import**
Reads Markdown notes from the notes folder into Space as imported pages (by default the "03 Products" and "02 Engineering" folders). Pages you edited in Log Inbox are left as they are.
Where you see it: Space > rail footer > "Import pages".

**Export (coming)**
Planned way to send pages back to the notes folder. Not built. The Time report has Copy and Download CSV, which are different.
Where you see it: nowhere yet.

## Navigation

**Rail**
The panel on the left of every page. On Daily it holds the month calendar and Recent days; on Space the page tree; on Time report the last weeks and the Show filter; on Settings the sections; on the Glossary an A-Z index. Below 960 px it becomes a drawer opened with the menu button.
Where you see it: the left of every page.

**Keys**
Four shortcuts that work on every page unless you are typing or a dialog is open: `n` jumps to the note line (it opens Daily first when you are elsewhere), `/` goes to the page search or filter, `[` and `]` step to the previous or next day (Daily) or week (Time report).
Where you see it: footer > Keys.

**First-run guide**
A walkthrough for confirming your timezone, connecting an agent, finding its report in Daily and Space, and preparing a draft. You can skip the guide and resume it later. Example activity stays out of your records.
Where you see it: Settings > Agents.

**Local setup**
Confirms the timezone and workspace profile Daily uses to organize your days. You can keep your records in Log Inbox without connecting a personal Markdown folder.
Where you see it: Settings > Agents on a new installation.

**Markdown sync**
Optional. Log Inbox keeps everything itself; turn sync on only if you also want your Daily records written to a Markdown folder (for example an Obsidian vault). When it is on, Settings shows the folder and the daily file template.
Where you see it: Settings > Markdown sync.

**Last agent report**
How long ago the newest agent report arrived, shown with a green dot in the footer of every page.
Where you see it: footer.
