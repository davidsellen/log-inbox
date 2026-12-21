# Daily and Knowledge Dashboard

The service exposes one authenticated browser workflow at `/`, centred on Daily. Reference notes are optional setup reached from Settings; existing Knowledge deep links remain usable. It is not a vault explorer or generic note editor.

## Workflow

The compact global header contains the home link and a quiet Settings action. Healthy connectivity has no badge. Network failures and server errors show a shared connection warning with Retry connection; checking connectivity does not reload the page or discard edits. Existing day-load and operation-specific recovery actions remain available.

Truly empty dates use one compact, date-aware state instead of empty notes, draft and evidence cards. Past days say nothing was recorded (not that no work occurred), today explains automatic activity, and future dates allow adding a note ahead of time. Date navigation and Search history remain available. Notes or arriving activity restore the normal workflow; generation failures, saved revisions and Apply recovery must never be hidden by this empty state. Evidence controls appear only when the selected date has events, and a no-match message appears only for a search. Service-wide intake and source details live in Settings → General, not beside a selected day's evidence.

1. Select a calendar date. The server resolves the day in the saved IANA timezone and returns only that interval.
2. Add optional owner-authored notes. They are saved immediately in SQLite, remain separate under **My notes**, and are never rewritten by the model.
3. Choose Create draft from the day's bounded automated evidence. The day itself shows generation state, elapsed time and the configured timeout, with Cancel or Retry as appropriate.
4. Optionally edit Outcome, Decision, Trade-off, Validation, Blocker, and Follow-up facts or omit evidence. Untouched evidence is included by default; no item-by-item decision is required. Pending omissions are saved automatically before the exact Apply preview. Structured edits create an immutable revision in SQLite.
5. Save edits before exporting or confirming a revision. **Copy summary**, **Download Markdown** and **Preview Markdown** share the server-rendered summary. Export leaves review and Apply state unchanged.
6. Choose **Mark as reviewed** to finish in the app. A new revision needs its own review. With Markdown sync enabled, **Review & save** stays available after review.
7. Check the destination and replacement in the Apply dialog. **Confirm Apply** writes the managed block and marks that revision reviewed on successful finalization. Time report prefers the reviewed revision while preserving attribution and owner overrides. A conflict requires a fresh preview. An interrupted write needs verification before a retry.

The screen states whether an action is read-only, saves app state, or writes Markdown. Late evidence is shown as an update; it never silently replaces an edited candidate.

Daily keeps notes and the draft together, with activity beside them on desktop and below them on narrow screens. A saved draft shows its revision, review and Apply state. **Preview Markdown** shows the export text. A separate disclosure keeps the previous reviewed summary available when the current one changes. The Apply dialog shows the destination and file change. Reference details stay collapsed while recovery messages remain visible.

The Daily draft card leads with one **Create draft** action and the line "Nothing is written to your daily note until you review and confirm." Draft style (AI summary or Activity list), model, privacy note and destination sit in a closed **Draft options** disclosure that opens itself for warnings. While writing, the status reads "Writing your draft… · step N of M"; its elapsed timer is hidden from assistive technology so the status region announces only stage changes. A failure shows "Couldn't write a summary this time" with "Your notes, activity and earlier draft are unchanged", focuses that heading once, and offers **Use activity list** first and **Try again** second; the raw message, code, model and time sit under **Technical details**. Today's activity starts collapsed and folds session start/stop signals into one group. If every event is such a signal, Create draft first explains that an AI summary would be thin and offers the activity list.

When preparation fails without a current draft, **Use activity list** (the activity record) is the recommended alternative. It replaces the empty draft area with **Activity record · not AI-summarized**, showing collapsed task groups with counts and expandable original messages. My notes stays separate. Editing, omission, Copy, and reviewed Apply use the existing controls; no evidence decision is mandatory. Previous AI failure details are collapsed inside the record. No model or Knowledge request is made, and existing drafts are never replaced. **Prepare structured draft** asks for replacement confirmation.

Generation is server-owned and survives browser navigation. Daily polls active work and exposes failures beside the draft instead of requiring a trip to Settings. Another active day is identified explicitly; duplicate generation is disabled. Sources, exact Markdown and help remain available through disclosure controls. Activity received reports collector receipts, not a promise of continuous producer connectivity.

Automated evidence opens in a bounded scrollable panel, including when preparation fails or no draft exists. Search matches message and source; Previous/Next moves focus through matching items and shows the current position. Filtering never changes inclusion. Generation status is grouped with the draft, with Browse activity, Cancel, and Retry actions as appropriate; it does not float over other recovery controls. Generated draft sections are bounded separately so long drafts do not push evidence out of reach. Activity receipts and connected sources appear with activity.

## Settings

Settings is a URL-addressable full page with Agents, Daily draft, Markdown sync, Overview and Account sections. Agents includes activity-source health, **Connect an agent** and the workspace-scoped recommended fields with recent source-level coverage. Connect an agent has Claude Code, Codex and Other tabs with numbered, copyable steps (API key variable, MCP registration, the Claude Code session hook, reporting rules for CLAUDE.md or AGENTS.md, restart). An editable Log Inbox address fills every command; commands name only the `LOG_INBOX_API_KEY` variable, never a key. **Check connection** shows when that agent type last reported. Saving recommended fields updates the reporting rules. Desktop uses native section links; small screens put the section links in a drawer. Only one section is visible at a time. Distinct section changes preserve edits and push browser history. Back to Daily restores the selected date, scroll position and unsaved Daily draft without refreshing the page. Leaving with unsaved settings asks once for confirmation. Escape does not dismiss a page.

Daily evidence shows post-redaction incoming metadata on demand. Owner corrections are stored as reversible workspace overlays associated with a task, session, or single event; they inform future grouping and generation while preserving received evidence and existing revisions.

Each form has its own explicit save, unsaved indicator and local feedback. Saving one section never marks another section's edits as saved. Optional migration details, mounted workspace information and recent preparation runs use disclosure controls. Reference notes remain optional setup, with return links to Settings and Daily.

Saves are disabled for invalid or unchanged values, except first-time preparation-policy activation and workspace setup. Destination still requires a matching preview. Completed migration appears under Maintenance; pending migration remains expanded.

First run requires explicit confirmation of a local profile and timezone. The guide in Agents is optional. Skipping it neither creates a profile nor enables Markdown sync. Existing profiles bypass first-run setup, and a mismatched workspace binding still requires recovery. Example reports are illustrative only and must never enter Daily, Space, Time report or model requests.

The owner can configure a Markdown destination separately. Preview validates the relative Daily root, filename pattern, optional template and link style. Saving the profile creates no folders or notes.

After the workspace profile exists, Preparation & retention exposes both policies together under a separate explicit save. Until that policy is saved, displayed defaults are inactive. Enabling preparation schedules review candidates after a day ends and shows recent run outcomes; it never writes Markdown. Saving also activates the disclosed raw-evidence, audit, and Apply-recovery retention periods even when preparation remains disabled.

Dismiss removes the exact visible candidate from reminders without writing or deleting anything. Reopen restores that same revision and warns when raw source evidence has expired. A dismissed day must be reopened before regeneration. Evidence that arrives after a preserved revision is labeled **New since this summary**; **Skip** explicitly defers that exact event so the older complete revision can still be reviewed and applied, and **Undo skip** reverses the choice. Skips are carried onto a rebuilt revision unless the new snapshot includes the event.

**Review new updates** lets the owner select individual reports. Owner notes never count toward the update total. Skipping everything leaves the summary unchanged and offers Undo. A rebuild carries unselected reports forward as skipped, with individual Undo available. Hand-edited drafts require confirmation before replacement. The comparison shows the earlier and rebuilt summaries. Accepting the rebuilt draft leaves it unreviewed. With Markdown enabled the owner can continue to the file preview. Only **Confirm Apply** authorizes the write.

Settings also exposes a reviewed, idempotent migration when legacy database or proposal-file state is detected. Migration mounts exist only in the Compose override and are never part of the ordinary runtime.

## History search and day navigation

Previous/next, the native date picker, Today and Search history are the primary Daily navigation surface. The recent-day list and its client module have been removed. An expandable **Needs attention** list uses the overview statuses to link directly to recent failed, unreviewed, stale or interrupted days; applied and dismissed days are not listed. A day with new updates reads "N new updates · Review" and opens the update dialog directly, also when that day is already shown. Today lists only failed generation and interrupted Apply; ordinary preparation/review/update states remain quiet. Status polling refreshes the attention list without replacing pending edits. An applied day shows **Applied to Markdown** and does not continue to display generation-ready messaging. Today uses the profile-local date and keeps unsaved edits when already on that day; changing dates retains the discard guard. Browser Back/Forward and returning from Settings preserve the existing navigation behavior. The backend overview still supplies profile-local Today, active generation and intake status; existing preference APIs remain compatible.

Search history opens a read-only modal, not another tab. Submit a literal phrase, identifier or error string to search all retained non-deleted manual notes, automated messages/sources and readable current drafts. Applied drafts are searchable while their app content is retained. Internal metadata, superseded revisions, reference-note collections and saved Markdown files are excluded; the overview lookback does not limit search. Empty results therefore do not prove work never happened.

Results are grouped newest-day-first, labelled by source and show highlighted excerpts. More results continues up to 20 matching days / 200 items per response, including continuation within a large day. A result opens the exact item, expands its section and highlights it without changing evidence decisions; activity beyond the initial 500-item day preview is fetched separately. Expired or changed targets produce a readable notice and preserve the return path.

Back to results and browser Back restore the query, loaded results, position and focus. Search inputs never trigger unsaved-edit warnings; genuinely unsaved day edits still do. Escape closes the modal. Query/results are session-memory state, not persistent browser storage or address-bar parameters. Search remains available without a working model. Experimental Ask and safe Markdown-file indexing are roadmap items, not shipped controls.

## Reference notes

Reference-note administration retains the small review queue for durable names found in recent retained evidence. Product, project, repository, application, service, module, work-item, and pull-request names can be linked to an existing canonical note or ignored. Source names, branches, task/session IDs, messages, and other transient diagnostics are not shown as linking work. An empty setup is normal: Daily works without reference notes.

**Names to review** is the primary surface. Choosing Link opens a bounded title/path search within enabled source collections; it never opens a file browser or returns note bodies. Choosing Ignore only removes that identity from the review list, and **Review again** reverses it. **Saved links** are grouped by canonical note and expose explicit change, pause/enable, and remove actions. Imported advanced rules remain visible but cannot be silently simplified by the basic editor.

Changes to links and ignored names are saved immediately in SQLite after the explicit action. They affect only new or regenerated Daily candidates; they never rewrite the current candidate or Markdown. Existing reviewed candidates therefore stay predictable.

The Daily sidebar shows **Context used** for every candidate. Used notes are grouped under the candidate workstream; when a local model received bounded source text, the exact frozen excerpt is available under **Excerpt sent to the model**. Link-only revisions say explicitly that no note text was used. For bounded-context revisions, the owner can include or exclude each note for the next generation. These choices remain an unsaved draft until **Regenerate with adjustments** creates a new immutable candidate and context snapshot; they never change the visible revision, source note, grouping, or canonical link in place. Normal regeneration preserves the current frozen exclusions. If saved links cannot be resolved because their notes are outside the enabled source collections, Reference notes reports the bounded resolver error and points back to collection setup instead of displaying an opaque boolean failure.

A small status distinguishes immutable frozen context from the current Knowledge setup. Ordinary setup or content changes are advisory; a removed or excluded source used by the revision is marked unavailable and blocks Apply until regeneration. Resolver, excerpt count, and snapshot ID stay under Technical details. Adjustment requests are bound to the exact visible revision so another session cannot silently apply stale choices.

For an eligible unedited candidate, **Compare without Knowledge** creates two private shadow drafts from the same frozen evidence, manual-note IDs, active model, and generation contract. Draft A/B identity stays hidden until the owner records which is more useful, which would take less editing, and which to continue with. Starting or closing the comparison changes no candidate or Markdown. Saving one decision reveals the assignment and atomically promotes only the selected validated arm as a new immutable revision.

## Source collections

Source collections are secondary setup under Knowledge. They define small, named sets of folders used to constrain canonical-note resolution, bounded local-model excerpts, and note search. Daily remains useful with no collections, but names cannot be manually linked until at least one collection provides safe note choices. Each collection shows only its name, purpose, included roots, exclusions, and active state; it does not expose a file tree or note browser.

Creating or editing a collection is review-first. The owner enters one to eight relative roots and optional exclusions, then reviews matched/eligible counts and any missing or oversized sources before Save is enabled. Missing reviewed roots are not created. Saving changes only SQLite configuration and never creates, moves, edits, or deletes Markdown. Pause controls whether future candidates may use the collection; Remove deletes only the definition.

Folder discovery is a bounded typeahead inside collection path fields. It returns safe relative directory paths only—never filenames or Markdown content. Knowledge loads independently from Daily, restores mutation access from a valid session after reload without persisting the CSRF token in browser storage, and has an addressable `?view=knowledge` URL with browser-history navigation.

## Boundaries

- No browser directory picker, IndexedDB vault, file tree, or general vault browsing.
- No proposal inbox, per-task staging queue, or background legacy writer.
- No automatic Apply and no edits outside the owned Daily block.
- The collector exposes only the ingestion-oriented `log_activity` MCP tool. Structured MCP inspection and separately authorized Apply remain future roadmap work.

The authoritative route and state contracts are in [Refocused Dashboard API](refocus-api.md) and [Daily domain](daily-domain.md).

## Generation selection

Daily distinguishes the next provider/model from the model that generated the displayed draft. A compact Change model disclosure offers saved, tested models; overrides stay in per-day session memory through navigation and Settings, and are consumed on successful generation. Retry uses the failed selection unless the owner explicitly changes it. Ordinary generation, reference adjustment and comparisons use captured selections consistently. Model-only replacement still requires confirmation for structured edits.

Settings → Generation saves the model default for explicit Semantic preparation. Default manual preparation and all scheduled preparation use source-based mode without a model. Manage connections and models is secondary setup with endpoint/key forms, discovery/manual model IDs, synthetic tests and connection-specific external-data consent. Generation-settings failures never block existing Daily review or Apply. Credentials are never returned to the browser; no-key local setup needs no master key. Details and operations are in [Choosing generation models](../generation-models.md).

Apply review hides only the exact generated ownership boundary pair in the readable before/after content, including writer-returned trailing line endings. Technical details exposes the unchanged exact marked Markdown. Draft previews and Copy retain their existing marker-free output.

## Compact dashboard

The authenticated Dashboard view (`/?view=dashboard`, also opened from the header) is an optional overview, separate from the selected Daily editor. It uses existing overview, automation and timing-history reads, with no new packages or stored data. Its three sections show preparation status, actionable days in the returned recent window, and bounded model results. Today’s routine preparation/review state stays quiet; failed generation and interrupted Apply remain actionable. Links open the relevant day or existing Settings.

Automatic preparation records are historical scheduler rows, not a live generation queue. Effective labels use server workspace-local today and the saved catch-up window: old pending entries outside the window are not scheduled; eligible pending entries are paused when automation is off. Presentation does not mutate those records or enable preparation. Manual generations remain in actual attempt history.

Model timing is end-to-end attempt duration, grouped by provider/model/profile/configuration digest/operation/reference mode over the latest 100 attempts. Completed samples with recorded progress may show median duration and workload range; failures/cancellations are separate outcomes, unknown provenance remains unknown, and no winner or quality rating is inferred from small or unequal workloads. Partial read failures identify unavailable or stale sections and leave Daily edits intact. Native HTML, CSS and JavaScript only.

Validation (2026-10-15): complete Chromium/Firefox suite passed 210 checks; 16 focused final checks cover effective scheduler labels, partial refresh failures, mobile layout, keyboard access, delayed navigation, deep links and first-run recovery. Independent review is clear. The Rust service was rebuilt in the local Compose image; live browser verification showed automation off, no active generation, seven inactive historical schedule records, Qwen timing samples, and no narrow-screen overflow. No dependencies, schema changes, schedule mutations, draft generation or Markdown writes were introduced by the dashboard. The compact Dashboard follows the existing branch delivery workflow; no PR or remote deployment is part of this change.
