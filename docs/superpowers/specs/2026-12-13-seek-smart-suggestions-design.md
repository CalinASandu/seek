# Smart suggestions: keep the SSD clean (design)

Status: for the user's approval, 2026-12-13. Questions from the builder check answered.

## Why

Space disappears even when the user installs nothing: Windows Update leftovers, temp folders, browser and app caches,
shader caches, crash dumps, logs, dev tool caches. The user wants Seek to stop that creep and keep the SSD "as clean as
possible", and to point out the big things they put there themselves and forgot (unplayed games, installers downloaded
long ago). The Overview already has a "Smart suggestions, coming soon" slot for this.

## Goals

- Find what can go, in two groups:
  - **Builds up by itself** (creep): known kinds of clutter that apps and Windows make and rebuild on their own.
  - **You may have forgotten**: big things the user put there: games not played in months, installers and archives in
    Downloads not touched in months, big files not changed or opened in a long time.
- Rank each suggestion by how much it frees and how sure Seek is, with the evidence written out ("why we think so"), as
  Leftovers does today.
- **Auto-clean, only for kinds the user switches on**, one switch per kind, on a schedule, while Seek runs in the tray.
- Show the result: on the Overview card ("12 GB you can free", "Auto-clean freed 3.1 GB this month") and in
  Recently removed (every run, every item, Put back works).

## Non-goals

- No AI model or cloud service; nothing about the user's files leaves the PC.
- No registry cleaning, no browser history, cookies or passwords (caches only, never profile data).
- Nothing from other Windows users' folders.
- Windows' own deep cleanups (the component store in `WinSxS`, `Windows.old`, the hibernation file, restore points):
  shown as one line each with their size when Seek knows it and a button that opens Windows' own Storage settings.
  Seek does not run them.
- Auto-clean never touches "You may have forgotten" items or anything detected by behaviour: those are always manual.

## Anti-goals (a failure even if it works)

- Removing something the user would miss. One wrong removal costs more trust than a hundred right ones.
- A background job the user can feel (disk or CPU busy while they work) or that nags.
- Suggestions that are vague ("junk files") or inflated (counting what won't actually be freed).

## The firm rules (carried over from the Decimator)

- The user sees exactly what is removed before a manual removal; any item or folder can be protected; protected paths are
  never touched, by hand or by auto-clean.
- Everything goes to the Recycle Bin. The first exception, agreed with the user: **items auto-clean put in the bin are
  emptied from it after 14 days** (only those, matched by their own records), since the bin frees nothing until emptied.
  Everything else in the bin is left alone. The 14 days is a setting.
- **Second exception (the user, 2026-12-13): the Windows-level kinds are deleted for good**, after the review and one UAC
  prompt: Windows Update downloads, Windows Temp, the Delivery Optimization cache, Windows crash dumps and the all-users
  error reports. Windows owns these files (they often can't go to the user's bin) and recreates them when needed, as its
  own Disk Cleanup does. The review sheet says plainly that these skip the Recycle Bin and can't be put back; Recently
  removed lists them as deleted. Every other kind, and everything else in Seek, still goes to the bin.
- Files in use, or changed within the kind's "keep newer than" window, are skipped, never forced.
- Junctions and symlinks are never followed.

## Approaches

1. Built-in list of known clutter only: precise and explainable, but misses what isn't listed.
2. Detection by behaviour only (folders that grow, look like caches, refill): finds unknown things, but guesses.
3. **Both, with a firm line (picked by the user, 2026-12-13).** Only kinds on the built-in list can ever be auto-cleaned.
   Detection only suggests, for manual review. A detected kind can join the list in a later release after we check it.

Auto-clean: **B, approved kinds (picked by the user)**. Alternatives were suggestions only (the creep returns until the
user opens the app) and fully automatic (Seek decides what goes, which breaks the Decimator's rule).

## How it works

### The built-in list (catalog)

Data in `seek-clean` (a new `catalog.rs`), one entry per kind:

- `id`, display name, one plain sentence of what it is and what happens after removal ("Chrome downloads these again
  when a page needs them").
- Where: paths relative to a known folder (the user's `%TEMP%`, `LocalAppData`, `RoamingAppData`, the Windows folder,
  `ProgramData`), with wildcards only for one level of profile or version folders (`Chrome\User Data\*\Cache`).
- What inside counts: all files, or files older than N days (Temp: 7 days); never the folder itself if the app needs it
  to exist.
- `needs_admin` (inside the Windows folder or `ProgramData`): manual only, one UAC prompt for all admin kinds together.
- `auto_allowed`: true only for user-level kinds the app rebuilds on its own. Every switch starts **off**.
- `only_if`: the app is installed (or the folder exists), so the list shows only what applies.

Starting list (the builder verifies each path on a real Windows 11 and in current docs, and drops any it can't confirm):

| Kind | Where | Admin | Auto allowed |
|---|---|---|---|
| Temporary files (yours) | `%TEMP%`, files older than 7 days | no | yes |
| Windows temporary files | `Windows\Temp`, older than 7 days | yes | no |
| Windows Update downloads | `Windows\SoftwareDistribution\Download` | yes | no |
| Delivery Optimization cache | `Windows\ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache` | yes | no |
| Crash dumps (apps) | `LocalAppData\CrashDumps` | no | yes |
| Crash dumps (Windows) | `Windows\Minidump`, `Windows\LiveKernelReports`, `Windows\MEMORY.DMP` | yes | no |
| Error reports | `LocalAppData\Microsoft\Windows\WER`, `ProgramData\Microsoft\Windows\WER` | user / admin | user part yes |
| Browser caches | Chrome, Edge, Brave, Opera, Vivaldi: `User Data\*\Cache`, `Code Cache`, `GPUCache`; Firefox `cache2` | no | yes |
| App caches | Discord, Slack, Teams, VS Code, Spotify (`Storage`), Steam `htmlcache` | no | yes |
| Shader caches | NVIDIA `DXCache`, `GLCache`; AMD `DxCache`; `LocalAppData\D3DSCache` | no | yes |
| Developer caches | npm `npm-cache`, pip `pip\cache`, Yarn, NuGet `http-cache`, Gradle `caches`, Cargo `registry\cache` | no | yes (re-download warned in its sentence) |

A kind with nothing to free is not shown.

### Detected by behaviour (manual only)

Folders under the user's AppData (and other non-system folders) that look like caches by name (`cache`, `caches`,
`temp`, `tmp`, `logs`, `crashes`, `GPUCache`, ...), are at least 200 MB, and are not covered by a catalog kind. Scored with
the existing evidence-and-points system (`confidence.rs`) into the existing levels: name, size, how fast it grew (from the
storage history when the folder is tracked), files mostly older than 30 days, the owning app still installed. Shown in
their own section with the levels and reasons, like Leftovers.

### You may have forgotten (manual only)

- **Games.** Steam: library folders and app manifests give the games, their size and their folder; the user's Steam
  config gives when each was last played. Other stores (Epic, GOG, Xbox, EA): installed games from their manifests or the
  Apps list, last played estimated from the newest file change or last open in the game folder (said so in the reasons).
  Suggested when not played in 90 days and at least 5 GB. The action is **uninstall through the Apps tab's flow** (the
  store's own uninstaller), never moving the game folder to the bin.
- **Downloads.** Installers (`.exe`, `.msi`, `.msix`), disk images (`.iso`) and archives (`.zip`, `.7z`, `.rar`) in the
  user's Downloads, at least 50 MB and not changed in 60 days. Extra evidence: the installed app with that name exists, or
  a folder next to the archive holds its unpacked files.
- **Big untouched files.** At least 1 GB, not changed in a year, in the user's own folders and other data drives (never
  Program Files, the Windows folder or AppData). For these final candidates only, Seek reads the real last-opened date
  from the disk when Windows keeps it, and leaves out anything opened in the last 6 months.

Thresholds are constants in one place, not settings.

### Where the numbers come from

Sizes and file lists come from Seek's index through the service (a new request alongside the Space requests), so finding
suggestions takes seconds and reads no folders. Right before anything is removed, the existing pre-checks read the disk
again (in use, protected, bin room, path length). The builder decides the request's shape; the index is the source,
never a separate disk walk, except for the final last-opened check of "Big untouched" candidates.

### The unit of removal

A kind's items are the entries directly inside its folder (each file or subfolder there), not every file deep down: a
subfolder counts when its newest file is older than the kind's window. The review sheet and Recently removed show one row
per kind, which opens to its items. This keeps the bin, the history and Put back at a sane number of entries.

### Removing

A new `Why::Clutter` (catalog and detected) and `Why::Forgotten` (downloads, big files) go through the existing
`prepare`, review sheet, `commit`, history and Put back. `protect::lock_for` gets one narrow change: a `Clutter` item
inside the Windows folder or `ProgramData` is allowed **only** when its path is inside a catalog kind marked
`needs_admin`; everything else stays locked as today. Games go through the Apps uninstall path.
User-level `Clutter` items need no exception: the AppData lock applies only to duplicates today. Detected folders use the
same pre-checks, skip files in use and leave anything changed in the last 30 days.
Admin kinds never stop Windows services and never take ownership of files: whatever is locked or refused is skipped and
said so. Only games with an uninstaller (an Apps row or the store's own) are suggested; the sheet says an uninstall can't
be undone, as the Apps tab does.

### Auto-clean

- Runs in the app process (it stays in the tray when the window is closed). Not in the SYSTEM service: user caches
  belong to the signed-in user, and admin kinds would need an unattended prompt.
- When: once a week, and also when the system drive's free space falls below 10 % (at most once a day). Only when the PC
  has been idle for a few minutes and is on AC power (or above 50 % battery). A run stops between files if the user
  becomes active.
- What: for each switched-on kind, its current items, passed through the same `lock_for` and pre-checks as a manual
  removal, then committed. A run's items are one group in Recently removed ("Auto-clean, Dec 13: 2.1 GB from 3 kinds").
- Emptying: items auto-clean put in the bin, still there after 14 days and not put back, are removed from the bin for good,
  matched by the bin path, size and time Seek recorded. Nothing else in the bin is touched.
- Records: the switches, the last run and the records used for emptying live in the app's own data folder next to the
  Decimator's history (per Windows user). An item with no record is never emptied. The 14 days is a minimum (emptying
  happens on the first run after it) and a changed setting applies to items already in the bin.
- Gentle: the run uses low-priority disk access and stops between items when the user is active; a missed week runs at the
  next idle moment. "Idle" is no keyboard or mouse input for 5 minutes; on a PC without a battery the power check passes.
- Auto-clean only runs while Seek runs. When "Start with Windows" is off, the Auto-clean settings say so with a button to
  turn it on.
- A kind whose items won't fit in the bin (`BinFull`) is skipped for that run.
- Quiet: no notifications. The Overview card shows what it freed this month; Settings shows the last run.

### Where it shows

- **Decimator: a new first tab, "Suggestions"**, in three sections: "Builds up by itself" (one row per kind: size,
  sentence, its Auto-clean switch, and a review button), "Looks like a cache" (detected, with levels), "You may have
  forgotten" (games, downloads, big files). Rows open to their files like Leftovers rows. Nothing is ticked for the user.
- **What "freed" means:** the card's "you can free" counts only items that pass the locks and the bin check. "Cleaned"
  counts what was moved at removal time; while it still sits in the bin the card adds "x GB in the Recycle Bin, emptied
  after 14 days", so the numbers never promise space that isn't free yet.
- **Overview:** the "Smart suggestions" card shows the total Seek can free and what auto-clean freed this month, and opens
  the tab. The headline can end with a button to the biggest suggestion.
- **Settings:** the Auto-clean switches in one list, the 14-day emptying setting, the last run.

## Checks the builder must keep

- Each catalog kind: a test with a fake folder tree that it finds exactly what it should (age windows, wildcards, profile
  folders, never the folder itself, never past a junction).
- `lock_for`: `Clutter` inside the Windows folder only for admin catalog paths; every other system path still locked;
  protected paths win.
- Auto-clean: never runs a kind that is off; skips files in use and newer than the window; stops when the user is active;
  bin emptying removes only its own records' items (real Recycle Bin tests, like the existing `recycle_real` ones).
- Forgotten: Steam manifest and last-played parsing from sample files; the Downloads and big-file rules at their edges.
- The UI: sections, switches, the Overview card numbers match the tab's (one shared function, as with leftovers).

## Left to the builder

The service request's shape; how the catalog is written (Rust table or embedded data file); the idle and power checks;
the exact layout and copy within the Decimator's existing style (no em dashes, plain sentences); the detection score's
point values (tuned on the user's real drives).
