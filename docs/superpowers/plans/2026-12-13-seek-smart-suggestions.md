# Smart suggestions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Suggestions tab in the Decimator that finds clutter that builds up by itself, folders that look like caches,
and big things the user forgot, with auto-clean for kinds the user switches on.

**Architecture:** Seek's index answers three new questions through the service (one level of children, folders by
name, old files), so finding suggestions reads no folders. `seek-clean` holds the catalog of known clutter, the
suggestion builders, the new removal kinds and the auto-clean rules as pure, tested functions. The Tauri app adds the
commands and a tray-side scheduler; the UI adds the tab, the Overview card and the settings.

**Tech Stack:** Rust (seek-core, seek-ipc, seek-service, seek-clean), Tauri 2, React + TypeScript, vitest.

**Spec:** `docs/superpowers/specs/2026-12-13-seek-smart-suggestions-design.md` (read it first; this plan argues from it).

## Global Constraints

- Never `git commit`; the user commits. No AI credit anywhere. Subagents use `model: "sonnet"`.
- Do not run `cargo fmt` (the project isn't rustfmt-formatted); keep the surrounding style.
- `seek-core` stays free of Windows dependencies. Timestamps are unix epoch milliseconds.
- Every removal: the user sees exactly what goes first; protected paths win; files in use are skipped, never forced.
- Recycle Bin for everything, except (1) catalog kinds marked `needs_admin`, deleted for good after review and one UAC
  prompt, and (2) items auto-clean itself put in the bin, emptied after `empty_after_days` (default 14).
- Every auto-clean switch starts off. Only catalog kinds with `auto_allowed` can have one.
- UI copy: plain sentences, no em dashes. One shared function for any number shown in two places.
- Checks after every task: `cargo test --workspace -- --test-threads=4`, `cargo clippy --workspace --all-targets -- -D warnings`;
  after UI tasks also `cd app; pnpm test; pnpm build`. Delete stray empty files in the repo root.

## Review Focus

1. **A catalog path that resolves wider than meant** (a wildcard matching the whole profile, a junction in `%TEMP%`
   pointing at Documents): only entries directly inside the resolved kind folder are items, junctions are never
   followed. Pinned in Task 3.
2. **The Windows-folder exception leaking**: `Clutter` inside `C:\Windows` must be allowed only inside an admin catalog
   path; `C:\Windows\System32\x` stays locked even with `Why::Clutter`. Pinned in Task 4.
3. **Emptying something that isn't auto-clean's**: an item put back, an item with no record, a manual removal, or a bin
   file whose size or time no longer matches the record must never be emptied. Pinned in Task 6.
4. **Auto-clean running a kind that is off, or while the user works**: pinned in Task 6 (pure decision functions).
5. **The Overview card and the tab disagreeing** (the leftovers bug again): both use one shared total. Pinned in Task 9.

---

### Task 1: Index queries in seek-core

**Files:** Create `crates/seek-core/src/suggest.rs`; modify `crates/seek-core/src/lib.rs` (`pub mod suggest;`).

**Interfaces:**
- Produces:
  - `#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)] #[serde(rename_all = "camelCase")] pub struct FoundEntry { pub path: String, pub is_dir: bool, pub size: u64, pub files: u64, pub newest_ms: i64 }`
    (`size`, `files`, `newest_ms` are totals of everything inside for a folder; for a file its own size, 1, its modified time).
  - `pub fn children(ix: &DeviceIndex, folder: &str) -> Option<Vec<FoundEntry>>` (`None` when the folder isn't in the
    index; links and reparse points are listed with their own size 0 and never descended into).
  - `pub fn folders_named(ix: &DeviceIndex, under: &[String], names: &[&str], min_size: u64) -> Vec<FoundEntry>`
    (case-insensitive exact name match; the outermost match only, never one inside another match).
  - `pub fn old_files(ix: &DeviceIndex, under: &[String], exts: &[&str], min_size: u64, changed_before_ms: i64, limit: usize) -> Vec<FoundEntry>`
    (empty `exts` = any; largest first; `limit` is a cap the caller states, and the result says nothing is hidden when
    under it).
- Uses `folder_facts.rs` totals and `DeviceIndex` row accessors.

- [ ] Tests in `suggest.rs` with `synth_index`/`DeviceIndex::from_raw`: `children_totals_each_entry_and_skips_links`,
  `children_of_an_unknown_folder_is_none`, `folders_named_matches_case_insensitive_and_keeps_the_outermost`,
  `old_files_filters_ext_size_age_and_sorts_largest_first`, `old_files_at_the_age_boundary` (changed exactly at
  `changed_before_ms` is not old).
- [ ] Implement; run the tests; run the global checks.

### Task 2: IPC requests and service handlers

**Files:** Modify `crates/seek-ipc/src/protocol.rs` (PROTOCOL_VERSION 8 → 9), `crates/seek-service/src/server.rs`,
`crates/seek-service/src/space.rs` or a new `crates/seek-service/src/suggest.rs` (handlers next to the Space ones).

**Interfaces:**
- Produces requests and responses (camelCase, original one-line style):
  - `Request::SuggestChildren { paths: Vec<String> }` → `Response::SuggestChildren { children: Vec<Option<Vec<FoundEntry>>> }`
  - `Request::SuggestFolders { under: Vec<String>, names: Vec<String>, min_size: u64 }` → `Response::SuggestFound { found: Vec<FoundEntry> }`
  - `Request::SuggestFiles { under: Vec<String>, exts: Vec<String>, min_size: u64, changed_before_ms: i64, limit: u32 }` → `Response::SuggestFound { found: Vec<FoundEntry> }`
- Paths are full paths (`C:\Users\...`); the handler finds the drive by mount point, loads its index like the Space
  view, and applies the same `hidden_for` rule as `history_inside` (a plain client gets nothing inside another user's
  profile).

- [ ] Protocol round-trip tests for the three requests (JSON shape like the existing ones).
- [ ] Service tests: a plain client asking for `T:\Users\bob` gets `None`/empty; an elevated one gets bob's entries; an
  unknown drive gets `None`.
- [ ] Implement; global checks.

### Task 3: The catalog

**Files:** Create `crates/seek-clean/src/catalog.rs`; modify `lib.rs`.

**Interfaces:**
- Produces:
  - `pub enum Base { Temp, LocalAppData, RoamingAppData, Windows, ProgramData, Profile }`
  - `pub struct Kind { pub id: &'static str, pub name: &'static str, pub about: &'static str, pub paths: &'static [(Base, &'static str)], pub older_than_days: u32, pub needs_admin: bool, pub auto_allowed: bool, pub only_files: bool }`
    (`paths` relative, `*` allowed for one path segment only; `only_files`: the kind's items are files, never subfolders,
    for kinds like `Windows\MEMORY.DMP`).
  - `pub static KINDS: &[Kind]`, the spec's starting table. **Verify each path** on this Windows 11 PC and in current
    vendor docs; drop a kind you can't confirm and note it in the task report.
  - `pub struct KnownFolders { pub temp: PathBuf, pub local: PathBuf, pub roaming: PathBuf, pub windows: PathBuf, pub program_data: PathBuf, pub profile: PathBuf }`
    with `KnownFolders::from_places(&Places)` (add the getters to `Places` it needs).
  - `pub fn resolve(kind: &Kind, known: &KnownFolders, list_dir: &dyn Fn(&Path) -> Vec<PathBuf>) -> Vec<PathBuf>`:
    expands `*` with `list_dir` (directories only, junctions excluded) and returns existing kind folders.
- [ ] Tests: `every_kind_has_a_sentence_and_no_em_dash`, `admin_kinds_are_never_auto_allowed`,
  `wildcard_expands_one_segment_only` (`User Data\*\Cache` finds `Default\Cache`, `Profile 1\Cache`, not
  `Default\Sub\Cache`), `resolve_skips_missing_folders`, `no_kind_resolves_to_a_known_folder_itself` (no kind's path
  is `Temp`'s parent, the profile, AppData roots or the Windows folder).
- [ ] Implement; global checks.

### Task 4: New removal kinds, locks, permanent delete

**Files:** Modify `crates/seek-clean/src/model.rs`, `protect.rs`, `engine.rs`, `elevated.rs`, `history.rs`, `reasons.rs`.

**Interfaces:**
- `Why::Clutter` (`"clutter"`) and `Why::Forgotten` (`"forgotten"`).
- `Candidate::Items { why: Why, kind: Option<String>, items: Vec<PathBuf>, permanent: bool, level: Option<Level>, reasons: Vec<Reason> }`:
  files or folders; `permanent` only allowed when `kind` names a catalog kind with `needs_admin` (the engine checks this
  against `catalog::KINDS`, never trusts the flag alone).
- `protect::lock_for`: `Clutter` inside the Windows folder or ProgramData is allowed only when inside a resolved
  `needs_admin` catalog path (pass the resolved admin paths in, or a `Places` method that has them); everything else
  unchanged. `Forgotten` is judged like `Picked` (duplicate rules: AppData, Program Files and tool folders locked).
- `history::Entry`: add `#[serde(default)] pub run: Option<String>` (auto-clean run id) and `#[serde(default)] pub deleted: bool`
  (deleted for good, no Put back).
- `elevated::check_item`: accepts `Clutter` items inside admin catalog paths only, and deletes them for good
  (`std::fs::remove_file` / `remove_dir_all` without following links); everything else unchanged.
- [ ] Tests: `clutter_in_windows_only_inside_admin_kinds` (`C:\Windows\Temp\x` allowed, `C:\Windows\System32\x` and
  `C:\Windows\Temp` itself locked), `clutter_in_program_data_only_inside_admin_kinds`, `protected_paths_win_for_clutter`,
  `permanent_is_refused_for_a_user_kind`, `forgotten_is_locked_like_picked`, `history_reads_old_entries_without_run_or_deleted`,
  `elevated_refuses_clutter_outside_admin_kinds`, `elevated_deletes_admin_clutter_without_following_a_junction`.
- [ ] Implement; global checks.

### Task 5: Building the suggestions

**Files:** Create `crates/seek-clean/src/suggest.rs`, `crates/seek-clean/src/games.rs`; modify `confidence.rs` (new
evidence rows for detected caches).

**Interfaces:**
- `pub trait SuggestIndex: Sync { fn children(&self, paths: &[PathBuf]) -> Vec<Option<Vec<FoundEntry>>>; fn folders_named(&self, under: &[PathBuf], names: &[&str], min_size: u64) -> Vec<FoundEntry>; fn old_files(&self, under: &[PathBuf], exts: &[&str], min_size: u64, changed_before_ms: i64, limit: usize) -> Vec<FoundEntry>; }`
  (Task 7 implements it over the service; tests use a fake).
- `pub struct KindRow { pub kind: &'static str, pub name, pub about, pub size: u64, pub items: Vec<FoundEntry>, pub needs_admin: bool, pub auto_allowed: bool }`
  and `pub fn creep(known: &KnownFolders, index: &dyn SuggestIndex, list_dir, now_ms: i64) -> Vec<KindRow>`: items are
  the children of each resolved folder whose `newest_ms` is older than the window; kinds with nothing are left out.
- `pub fn detected(places: &Places, index: &dyn SuggestIndex, covered: &[PathBuf], growth: &dyn Fn(&str) -> Option<i64>, now_ms) -> Vec<LeftoverRow>`
  (reuse `LeftoverRow`; names `cache`, `caches`, `temp`, `tmp`, `logs`, `crashes`, `gpucache`, `crashpad`; ≥ 200 MB;
  not inside a `covered` catalog folder; scored with new `Evidence` rows: name, size, growth per month, mostly older
  than 30 days, owner app still installed; levels from `confidence::level`).
- `pub fn downloads(places, index, now_ms) -> Vec<LeftoverRow>` and `pub fn big_untouched(places, data_roots, index, last_open: &dyn Fn(&Path) -> Option<i64>, now_ms) -> Vec<LeftoverRow>`
  with the spec's thresholds as constants at the top of `suggest.rs`.
- `games.rs`: `pub struct Game { pub name: String, pub folder: PathBuf, pub size: u64, pub last_played_ms: Option<i64>, pub estimated: bool, pub app_id: Option<String> }`;
  `pub fn steam_games(steam_root: &Path) -> Vec<Game>` (parse `libraryfolders.vdf`, `appmanifest_*.acf`, and
  `userdata\*\config\localconfig.vdf` `LastPlayed`); `pub fn forgotten_games(games, apps: &[AppRow], now_ms) -> Vec<Game>`
  (only games with an uninstaller: an `AppRow` matched by Steam app id `Steam App <id>` or install folder).
- [ ] Tests with sample VDF/ACF files under `crates/seek-clean/tests/data/steam/`: `steam_games_reads_libraries_and_last_played`,
  `a_game_without_an_uninstaller_is_not_suggested`, `games_played_within_90_days_or_under_5_gb_are_not_suggested`.
- [ ] Tests with a fake index: `creep_lists_only_entries_older_than_the_window`, `creep_leaves_out_empty_kinds`,
  `detected_skips_catalog_folders_and_small_ones`, `downloads_at_the_60_day_and_50_mb_edges`,
  `big_untouched_leaves_out_recently_opened_and_system_folders`.
- [ ] Implement; global checks.

### Task 6: Auto-clean rules

**Files:** Create `crates/seek-clean/src/autoclean.rs`; modify `recycle.rs` (a function that removes one recorded
item from the bin for good, both its `$R` and `$I` files).

**Interfaces:**
- `#[derive(Serialize, Deserialize, Default)] pub struct AutoSettings { pub kinds: Vec<String>, pub empty_after_days: u32 (default 14), pub last_run_ms: i64, pub last_low_run_ms: i64 }`
- `pub fn due(s: &AutoSettings, now_ms: i64, free_ratio: f64) -> bool`: a week since `last_run_ms`, or free space under
  10 % and a day since `last_low_run_ms`; never with no kinds on.
- `pub fn can_run(idle_ms: u64, on_battery: bool, battery_pct: Option<u8>) -> bool`: idle ≥ 5 min; on battery only above 50 %.
- `pub fn run_items(rows: &[KindRow], s: &AutoSettings) -> Vec<(String, FoundEntry)>`: only kinds switched on **and**
  `auto_allowed` (a kind id in settings that isn't `auto_allowed` is ignored).
- `pub fn to_empty(entries: &[history::Entry], now_ms: i64, days: u32) -> Vec<&history::Entry>`: entries with `run`
  set, moved to the bin, not put back, not deleted, older than `days`.
- `recycle::purge(entry: &history::Entry, check: &dyn BinRestore) -> Result<(), String>`: removes it only when the bin
  file still matches the record (size and deletion time, as Put back checks).
- [ ] Tests: `due_weekly_and_when_low_at_most_daily`, `never_due_with_nothing_on`, `can_run_edges`,
  `run_items_ignores_kinds_that_are_off_or_not_auto_allowed`, `to_empty_only_takes_auto_clean_items_past_the_window`
  (put back, deleted, manual, newer: all left), and a real-bin test next to `recycle_real`:
  `purge_removes_only_a_matching_item` (a changed size is refused).
- [ ] Implement; global checks.

### Task 7: The app's commands and scheduler

**Files:** Modify `app/src-tauri/src/cleanup.rs` (commands), `app/src-tauri/src/lib.rs` (register; start the
scheduler thread), `app/src-tauri/src/settings.rs` (store `AutoSettings` in the same `settings.json` under
`autoClean`, `#[serde(default)]`), create `app/src-tauri/src/autoclean_task.rs` (the loop).

**Interfaces:**
- `impl suggest::SuggestIndex for ServiceIndex` over the Task 2 requests (falls back to empty answers with a warning).
- Commands: `clean_suggestions() -> Suggestions { creep: Vec<KindRow>, detected: Vec<LeftoverRow>, forgotten: Vec<LeftoverRow>, games: Vec<GameRow>, windows_extras: Vec<ExtraRow> }`
  (rows get ids through `listing_of`-style bookkeeping so `clean_prepare` can resolve them); `PrepareRequest::Suggestions { ids }`;
  `autoclean_get() -> AutoSettings`, `autoclean_set(kinds, empty_after_days)`; `open_storage_settings()` (opens
  `ms-settings:storagesense`).
- The loop: every 10 minutes checks `due` and `can_run` (`GetLastInputInfo`, `GetSystemPowerStatus`), runs
  `creep` → `run_items` → engine `prepare` + `commit` with a run id, then `to_empty` → `purge`; between items it rechecks
  idle and stops when the user is active; sets low I/O priority on its thread for the run.
- [ ] Tests (Rust, in `cleanup/tests.rs`): the prepare path for a suggestion id; a run with a fake engine records `run`
  on every entry; `autoclean_set` drops ids that aren't `auto_allowed`.
- [ ] Implement; global checks.

### Task 8: The Suggestions tab

**Files:** Modify `app/src/api/types.ts`, `api/tauri.ts`, `api/mock.ts`, `api/mockClean.ts`,
`app/src/components/clean/CleanView.tsx` (`CleanTab` gets `"suggestions"`, first), `hooks/useCleanup.ts`; create
`app/src/components/clean/SuggestionsTab.tsx`; reuse `LeftRow`-style rows, `ConfidenceMeter`, `ReasonList`, the review
sheet and `Segmented`/switch styles.

**Interfaces:** TS mirrors of Task 7's `Suggestions`, `KindRow`, `GameRow`, `ExtraRow`, `AutoSettings`;
`suggestionsTotal(s: Suggestions): number` in `lib/clean.ts` (the one total, shared with Task 9).
- Sections in order: "Builds up by itself" (row: name, size, sentence, Auto-clean switch when `autoAllowed`, "Review"),
  "Looks like a cache", "You may have forgotten" (games first, then downloads, big files), then "Windows can clean
  these itself" (extras with sizes and one button to Storage settings). Nothing ticked for the user. Admin kinds say
  "Deleted for good, not to the Recycle Bin" in the row and the review sheet.
- [ ] Tests (`app/src/test/suggestions.test.tsx`): sections render from the mock; turning a switch calls `autocleanSet`;
  an admin kind's review sheet shows the "deleted for good" line; a game opens the uninstall flow, not a folder review;
  no NaN/undefined text; a kind with 0 bytes is not shown.
- [ ] Implement; `pnpm test`, `pnpm build`; check in the browser preview (`pnpm dev`, port 1420) and take a screenshot.

### Task 9: Overview card, Settings, autostart nudge

**Files:** Modify `app/src/components/overview/OverviewView.tsx` (the "Smart suggestions" row), the Settings view
(Auto-clean section), `api/types.ts` if needed.

**Interfaces:** the card shows `suggestionsTotal` ("12 GB you can free") and, when auto-clean ran this month, "Auto-clean
cleaned 3.1 GB this month" plus "x GB in the Recycle Bin, emptied after 14 days" while some is still there (from
`clean_history` entries with `run`). Clicking opens the Decimator on Suggestions. Settings: the switches list, the days
field, the last run, and when `startWithWindows` is off: "Auto-clean only runs while Seek runs" with a button that
turns it on.
- [ ] Tests: the card total equals the tab total for the same mock data (Review Focus 5); the autostart line shows only
  when it's off; the bin line shows only while auto-clean items are in the bin.
- [ ] Implement; `pnpm test`, `pnpm build`; preview screenshot.

### Task 10: Wrap-up

- [ ] Full checks (global list). Real-window checklist for the user in `docs/NEXT_STEPS.md`: the tab on the real C:,
  one manual removal of a user kind, one admin kind (one UAC, gone for good), switching a kind on and seeing a run in
  Recently removed (force a run with a debug command or by setting `last_run_ms` back), Put back of an auto-cleaned item.
- [ ] Update `docs/NEXT_STEPS.md` (what was built, checks, what the user still has to try). Leave everything uncommitted.
