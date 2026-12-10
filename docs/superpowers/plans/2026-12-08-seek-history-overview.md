# Storage History + Overview Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The service records each own drive's fill, folder sizes and big deletions over time; the app opens on an Overview
that tells that story with charts and a headline.

**Architecture:** `seek-core::history` holds the OS-free parts (data types, the rebuilt past, folder picking, pruning).
`seek-service::history` samples, stores one JSON file per drive and serves two IPC requests. The app gets an Overview area
built first on mock data (reviewed by the user), then wired to the service.

**Tech Stack:** Rust (seek-core, seek-ipc, seek-service, Tauri backend), React + TS, hand-rolled SVG charts.

**Spec:** `docs/superpowers/specs/2026-12-08-seek-history-overview-design.md`

## Global Constraints

- `seek-core` has no Windows dependencies. Timestamps are unix epoch **milliseconds**.
- Own drives only get history; other PCs' drives, network shares and app-fed drives (Google Drive) show today's fill only.
- History never loads a parked drive's index. Idle service memory must not rise measurably (`seek memory`).
- Never commit unless the user says so.
- Protocol version bumps; app and service are rebuilt together.
- Charts: hand-rolled SVG, no new chart dependency. Shared `Segmented` style for the range switch.
- Folder names of other users' profiles are never sent to a non-elevated client (same rule as Space).

## Review Focus

1. A drive seen for the first time (no samples yet): Overview shows the rebuilt past and a plain headline, no crash, no NaN.
2. A drive that was removed or reformatted (new device id, old history file): old file is ignored, never mixed in.
3. Clock jumps (sample time earlier than the last one): the sample is dropped, the line never goes backwards in time.
4. Service restarted many times a day: fill samples are not taken more often than every 6 h except at connect/start, and the
   file stays small.
5. A non-elevated client asking for history of C: gets no other users' profile folder names.

---

## Data shapes (shared by all tasks)

In `crates/seek-core/src/history.rs` (serde, camelCase JSON):

```rust
pub struct FillSample { pub time_ms: i64, pub used: u64, pub total: u64 }
pub struct FolderSnapshot { pub day_ms: i64, pub folders: Vec<(String, u64)> } // full paths, plus "" = everything else
pub struct GoneFile { pub path: String, pub size: u64, pub seen_ms: i64 }
pub struct DriveHistory { pub version: u32, pub fill: Vec<FillSample>, pub folders: Vec<FolderSnapshot>, pub gone: Vec<GoneFile> }
pub struct PastMonth { pub month_ms: i64, pub folders: Vec<(String, u64)> } // bytes that arrived that month, per folder
```

Constants: `GONE_MIN_BYTES = 100 * 1024 * 1024`, `GONE_KEEP = 200`, `FILL_EVERY_MS = 6 h`, `DENSE_DAYS = 90`.
Folders tracked: down to depth 3 below the drive root, each ≥ max(1 GiB, 0.5 % of the drive), at most 40; the rest goes to "".

---

### Task 1: Overview UI on mock data (orchestrator, with design skills)

**Files:** Create `app/src/components/overview/{OverviewView,FillChart,FlowBars,MovedFolders,GoneList,FreeUp,Headline}.tsx`,
`app/src/lib/headlines.ts`, `app/src/api/mockHistory.ts`, `app/src/styles/overview.css`, `app/src/test/overview.test.tsx`.
Modify `app/src/components/ViewSwitch.tsx` (add `overview`, first), `app/src/App.tsx` (default view, `Ctrl+Shift+O`),
`app/src/api/types.ts` + `app/src/api/index.ts` (`historyGet`, `historyPast` on `SeekApi`, mock implementation).

**Interfaces — produces:** `SeekApi.historyGet(deviceId, fromMs): Promise<DriveHistory>`,
`SeekApi.historyPast(deviceId): Promise<PastMonth[]>`; `pickHeadline(input: HeadlineInput, last?: string): { text: string; key: string }`.

- [ ] Read the dataviz skill and `emil-design-eng`/`frontend-design` before drawing; match the Space view's palette and tokens.
- [ ] Mock data: 3 drives (C: steady growth to 88 %, D: big drop after a cleanup, a new USB with 2 days), 14 months of past.
- [ ] Tests: `pickHeadline` never returns the same key twice in a row; under 3 days of samples → plain text; all numbers in
      the text come from the input. Overview renders with zero samples (Review Focus 1) without `NaN` in the DOM.
- [ ] Build the area; review light/dark at 1200×760 and 900×560 in `pnpm dev`; screenshots to the user. **Stop for the user's
      approval of the look and the headline pool.**

### Task 2: seek-core history (agent, parallel with Task 1)

**Files:** Create `crates/seek-core/src/history.rs` (+ `pub mod history` in lib.rs).

- `pub fn tracked_folders(ix: &DeviceIndex, t: &FolderTotals, drive_total: u64) -> Vec<(String, u64)>` — per the folder rule above.
- `pub fn past(ix: &DeviceIndex, folders: &[String]) -> Vec<PastMonth>` — each live file at `min(created, modified)` (ignore
  0/negative), summed per calendar month (UTC) per deepest tracked folder containing it, else "".
- `impl DriveHistory { pub fn add_fill(&mut self, s: FillSample, now_ms: i64) -> bool; pub fn add_folders(&mut self, s: FolderSnapshot) -> bool; pub fn add_gone(&mut self, g: GoneFile); pub fn prune(&mut self, now_ms: i64) }`
  - `add_fill` drops a sample older than the last (Review Focus 3) and one within `FILL_EVERY_MS` of the last unless `used`
    changed by ≥ 1 % (connect/start samples still count when they differ). Returns whether it was kept.
  - `add_folders` keeps one snapshot per UTC day (replaces the same day).
  - `prune`: fill → all within `DENSE_DAYS`, then the last sample of each day; folders → daily within `DENSE_DAYS`, then
    weekly; gone → newest `GONE_KEEP`.
- Tests (in the same file): each rule above with exact values; `past` on a synthetic index (two folders, a copied file whose
  created > modified lands at modified's month).

### Task 3: service storage, sampling, IPC (agent, after Task 2)

**Files:** Create `crates/seek-service/src/history.rs`; modify `state.rs` (a `history: HistoryStore`), `monitor.rs` (fill
sample at start, connect and on the 6 h tick), `journal_ops.rs` + `parking.rs::finish_load` (gone files: before
`ix.apply`, for each `Change::Delete` of a live file ≥ `GONE_MIN_BYTES`, record path/size/now), the full-rescan replacement in
`monitor.rs` (diff old vs new by id for big files that left), `server.rs` (requests), `crates/seek-ipc/src/protocol.rs`.

- `HistoryStore` keeps `DriveHistory` per own device in memory only while being written; files at
  `<data dir>\history\<device-id>.json`, written temp + rename. Loaded lazily per request.
- Folder snapshot: on the existing 5 s idle tick, for each own device whose index **is already loaded** and has no snapshot
  for today, compute `tracked_folders` from the cached Space totals (full totals, no mask) and store.
- IPC: `Request::HistoryGet { device_id, from_ms }` → `Response::History { history: DriveHistory }`;
  `Request::HistoryPast { device_id }` → `Response::HistoryPast { months: Vec<PastMonth> }` (loads the index like Space does,
  cached by index version). Both filter folder paths under other users' profiles for non-elevated clients
  (reuse `access.rs`). Unknown/remote device → empty history. Bump `PROTOCOL_VERSION`.
- Tests: deleting a 200 MB row records one gone file, a 50 MB row none; a parked drive gets no snapshot and is not loaded by
  the tick; a non-elevated caller gets no `C:\Users\<other>` folder (Review Focus 5); a new device id never reads another's
  file (Review Focus 2); restart-heavy sampling keeps ≤ 1 sample per 6 h when used is unchanged (Review Focus 4).

### Task 4: wire the app (after Tasks 1 approved and 3)

**Files:** `app/src-tauri/src/commands.rs` (`history_get`, `history_past`), `app/src/api/tauri.ts`.
- [ ] Real window, light and dark: Overview with the real drives; check numbers against Explorer's used space.
- [ ] Full checks: `cargo test --workspace`, clippy `-D warnings`, `pnpm test`, `pnpm build`; `seek memory` idle unchanged.
- [ ] Update `docs/NEXT_STEPS.md`.
