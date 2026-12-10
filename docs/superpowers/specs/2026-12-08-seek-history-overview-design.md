# Seek: storage history and the Overview

_2026-12-08. Status: draft for the user's approval._

## Why

The user wants to see how their drives fill up and empty over time, and to be nudged, with some humour, to clean up.
"Another 30 GB eaten this month. Your SSD has feelings too." The Overview becomes the first thing Seek shows. It has to
look really good: this is the app's face.

## Goals

1. **History of every own drive**, going up and down, from the day Seek with this feature is installed, deletions included
   (user, 2026-12-08). Only the time before that is rebuilt from file dates and goes up only.
2. **The past, rebuilt** from the dates of the files on disk today, so the chart is not empty on day one.
3. **Where it went:** per top-level folder, how much each grew or shrank in a period.
4. **Big deletions remembered:** a short list of large files that disappeared (name, size, when Seek saw it go).
5. **Overview area**, opened by default: one headline from the real numbers, the charts, the folders that moved, and what the
   Decimator can free right now (duplicates, leftovers), each with a button that opens it.

## Non-goals (for now)

- Smart delete (unused files, caches): its own project later. The Overview gets a slot it plugs into.
- A separate History area in the title bar (user, 2026-12-08: "leave Overview there for now").
- History of other PCs' drives. Their drives show today's fill only. (Syncing histories later is possible.)
- Network shares and Google Drive: today's fill only, no history (no reliable free space, app-fed).

## Anti-goals

- A wrong number in a joke. Every headline is computed from stored data; if the data is too thin, the headline is plain.
- Nagging: the same line twice in a row, or a roast on a quiet week.
- Background cost: the service must stay near idle (21 MB) in the tray. History must not keep indexes loaded.

## Approaches considered

User picked: history and the Overview first, smart delete later (2026-12-08). The storage approach below is my call.

| | How | Trade-off |
|---|---|---|
| **A (chosen)** | Service samples each own drive's used bytes (from the volume, no index needed) a few times a day, and once a day stores top-level folder totals when the index is loaded anyway. Folder growth = difference between daily snapshots. The past is computed on request from file dates. | Exact fill line at near-zero cost. Per-folder growth is net per day (a folder that gained 5 and lost 5 shows 0). |
| B | Count added/removed bytes per folder inside `DeviceIndex::apply`. | Exact gross in/out, but a parked drive's changes are applied (and dated) only when it next loads, and it adds work to the hottest path. |
| C | The window samples while it is open. | Misses everything while the window is closed. |

A's one weakness (net, not gross, per folder) does not hurt the story the Overview tells. Added vs removed bars per period come
from the fill line itself (positive vs negative daily steps), which is exact.

## Design

### Data (service, `seek-service`, own drives only)

- `history/<device-id>.json` in the service data dir, one file per drive, small:
  - `fill`: `[time_ms, used_bytes]`, sampled at service start, every 6 h, and when a drive connects. Kept: every sample for
    90 days, then one per day, forever (~10 KB/year).
  - `folders`: once per day per drive, `{ day, totals: { "<top folder>": bytes } }` for top-level folders over 0.5 % of the
    drive plus an "other" bucket. Taken when the drive's index is loaded for any reason (my call: never wakes a parked drive;
    the open window already keeps visible drives loaded, so a day the window is opened gets a snapshot, a day it isn't
    doesn't). Kept: daily for 90 days, then weekly.
  - `gone`: big files that disappeared (≥ 100 MB): `{ name, folder, size, seen_ms }`, newest 200 kept. Recorded where
    deletes are applied (the deleted row's size is read before it goes); full rescans that replace an index first diff it
    for big files that disappeared.
- Timestamps in epoch milliseconds, as everywhere.

### The past (computed, not stored)

- `HistoryPast { device_id }`: one pass over the index; each file is placed at `min(created, modified)` (a copy gets a new
  created date), summed per month, per top-level folder. Answers "how today's files arrived". Same cost class as Space
  totals (~0.1 s / 2M rows), cached like them.
- Shown as a different line style (dotted, "rebuilt from file dates") until real samples take over.
- **Joining the real line (my call):** the past counts only indexed files that still exist, so it ends below the volume's real
  used bytes (system files, pagefile, unindexed space). It is shifted up by that constant gap so its last point meets the first
  real sample, and labelled "rebuilt from file dates; deleted files and system space not included". "Where it went" uses real
  snapshots only; before there are 2 snapshots it shows the past's per-folder arrivals, labelled as such.

### IPC

- `HistoryGet { device_id, from_ms }` → fill samples, folder snapshots, gone list.
- `HistoryPast { device_id }` → monthly arrival totals per folder.
- Protocol version bump (app and service rebuilt together).

### Overview (app)

- New area, first in the title bar switch: **Overview · Search · Space · Decimator** (`Ctrl+Shift+O`), opened at start.
- Top: the headline (large, one sentence, cheeky only when the numbers are) and a quieter line under it with the plain facts
  ("C: 412 of 476 GB · +31 GB in 30 days").
- Main chart: fill over time per drive (own drives), range switch **30 d · 6 mo · 1 y · All** (the shared Segmented style).
  Rebuilt past dotted, real history solid. Today's dot pulses once on open. Hover shows the date and value.
- Under it, added/removed bars per day or month.
- "Where it went": the top folders by growth in the range, each with a small sparkline; click opens it in Space.
- "Big files that left": the gone list, compact.
- "Free up space now": what the Decimator already found (duplicates freeable, leftovers), each with a button to the right tab.
  Smart delete plugs in here later.
- Forecast line when the trend is steady: "C: full around March at this rate" (linear fit over 30 days, shown only if the fit
  is good and the date is under 2 years away).
- **Several drives (my call, reviewed in the mock):** one chart with a line per own drive; clicking a drive's line or legend
  focuses it (the bars, folders and forecast follow the focused drive; default: the drive that changed most in the range).
  The headline is about the drive with the biggest story.
- **Free up space now (my call):** shows only what is already known (remembered duplicate results, the Leftovers list). If no
  duplicate scan has run, a "Find duplicates" button starts one, never automatically.
- Headline inputs: fill history, folder snapshots, and space freed by the Decimator (its Recently removed history). Fixed
  thresholds, not settings.
- **Order (my call):** the Overview is built and reviewed by the user on mock data first; the service side is built in
  parallel since the data shapes are fixed here; wiring comes after the user approves the look.
- Visual direction: the app's Apple style (Inter, system colours, Mica sidebar, solid sheet), light and dark. Charts drawn in
  SVG with the Space view's palette; motion with the existing spring tokens, honouring reduced motion. The look is reviewed on
  mock data in the browser preview before the service work is wired.

### Headlines

- Picked from a pool of templates by what happened (grew a lot, shrank, steady, nearly full, freed space with Seek, new drive,
  first day). Each template has 3+ variants; never the same line twice in a row; plain wording when data covers under 3 days.
- Written in English, short, never insulting the user, the joke is about the drive.

## Constraints

- `seek-core` stays OS-free (`HistoryPast` lives there; volume sampling in the service).
- No new dependencies unless needed for charts (prefer hand-rolled SVG like the sunburst).
- Idle service memory must not rise measurably; `seek memory` checks it.

## Left to the builder

- Exact sampling moments and storage format details within the above.
- Headline pool wording (the user reviews it in the mock).
- Chart details (axes, ticks, tooltips) within the visual direction; reviewed in the mock first.
