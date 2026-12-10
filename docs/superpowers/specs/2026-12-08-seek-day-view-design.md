# Overview: day by day, and taking a day's space back

## Why
"I want a way to diagnose what happened with my space and how to take it back." The Overview shows a % full line and
small in/out bars. The user wants to see which days (or weeks) the space went, click one (+10 GB), see what files
arrived then, and remove the ones they don't want.

## Decided with the user (2026-12-08)
- The chart gets a switch: **Day by day** (new default, remembered) and **Fill** (today's % full line).
- A bar is a **day** in the 30-day range and a **week** in 6 months, 1 year and All.
- **Take it back = remove through the Decimator**: the user ticks files, they go through the Decimator's review sheet
  to the Recycle Bin. Nothing pre-ticked; protected items stay locked; Put back works from Recently removed.

## What the user sees
1. **Day by day** chart, for the selected drive: one bar per day/week; up = space added, down = space freed (the same
   numbers as today's in/out bars, now the main chart, larger, with an axis in GB). Rebuilt periods (from file dates,
   before history began) are paler and only go up. The biggest bar of the range is labelled (+10.2 GB). Hover shows the
   date and +in / −out. Click (or Enter on a focused bar) selects it.
2. **The selected day's panel**, under the chart (replaces nothing; the lists below stay):
   - Title: "Tue 3 Dec: +10.2 GB in, −1.1 GB out".
   - **Where it landed**: up to 6 deepest folders that day's new files went to (the `landed` rule already built), each
     opens in Space.
   - **Biggest new files**: up to 50 files that arrived in that day/week on that drive, largest first: name, short
     folder hint, size, time. Each has a checkbox (none ticked) and Show in Explorer.
   - **Gone that day**: the big files (100 MB+) history saw leave, as now, filtered to that bar.
   - A button **Review N files (X GB)** opens the Decimator's review sheet with the ticked files. From there it is the
     Decimator's flow, unchanged.
3. Fill view: unchanged. The selected bar stays selected when switching back and forth.

## How
- **seek-core** `arrived(ix, from_ms, to_ms, limit) -> Vec<row>`: live files with arrival time (created, else modified;
  same rule as `landed`) in [from, to), largest first. `landed` gains a `to_ms` bound.
- **Service**: request `HistoryDay { device_id, from_ms, to_ms }` → `{ folders: [(path, bytes)], files: [ResultRow] }`.
  Own drives only, other users' hidden folders filtered like `HistoryInside`, loads the index like Space does.
  `HistoryInside` keeps working (to = now). Protocol v8.
- **Tauri** `day_files(device_id, from_ms, to_ms)`: asks the service, remembers the returned files in the clean state
  under ids (like leftovers), returns them with those ids. The window never sends a path to remove.
- **Decimator**: new `Why::Picked` and `Candidate::Picked { path }`, prepared from `{ kind: "picked", ids }` resolved
  against what `day_files` listed. Rules in the engine, each with its own test:
  - files only (a folder is `UnsupportedPath`), never admin;
  - the same locks as a duplicate copy: system, other users, Program Files, ProgramData, AppData, tool folders,
    protected paths, cloud placeholders, links, no Recycle Bin / bin full / path too long;
  - recycled, never deleted; recorded in Recently removed ("Picked in Overview"), Put back works.
  So a Docker disk in AppData shows as locked ("app data") with Show in Explorer still available.
- **UI**: `TimeChart` gets the bar mode; a `DayPanel` component; the review opens the existing `ReviewSheet`.

## Not now
- Per-file history (what was deleted below 100 MB is not known; the panel says only big files are remembered).
- Moving files to another drive instead of removing.
- Smart suggestions (item 4 of the plan) will later reuse this panel.

## Builder's calls
- 50 files per bar, 6 folders: enough to explain a bar without paging.
- A week's panel title shows the date span ("25 Nov – 1 Dec").
- Mock data gives each story a few days with clear spikes and files to remove, for `pnpm dev`.
