<div align="center">

<img src="app/src-tauri/icons/seek.svg" width="76" alt="Seek logo">

# Seek

**Instant file-name search for Windows that never forgets a drive.**

Type a few letters and get every matching file on every disk in milliseconds. That includes USB sticks,
backup drives and NAS shares that aren't plugged in right now.

[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D6?style=flat-square&logo=windows11&logoColor=white)](#install)
[![Rust](https://img.shields.io/badge/core-Rust-B7410E?style=flat-square&logo=rust&logoColor=white)](crates/)
[![Tauri](https://img.shields.io/badge/app-Tauri%202%20%2B%20React-24C8DB?style=flat-square&logo=tauri&logoColor=white)](app/)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-3b82f6?style=flat-square)](#license)
[![Status](https://img.shields.io/badge/status-early%20development-f59e0b?style=flat-square)](docs/NEXT_STEPS.md)

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/hero-light.svg">
  <img src="docs/assets/hero-dark.svg" width="860" alt="Typing “report ext:pdf” in Seek: matching PDFs appear instantly, including two from drives that are currently offline">
</picture>

</div>

---

## Why Seek

Tools like *Everything* made instant file search normal on Windows, but they forget a drive as soon as you
unplug it. **Seek keeps every device it has ever indexed.** When you search for `thesis final`, you also
find the copy on the backup disk in your drawer. Seek shows which drive the file is on, where it was, and
when the drive was last connected.

<table>
<tr>
<td width="33%" valign="top">

### ⚡ Instant
Searches 2.8 million files in **1.7–7.5 ms** on a typical laptop. The index is a compact, column-oriented
structure in memory, and searches run on every CPU core.

</td>
<td width="33%" valign="top">

### 💾 Remembers offline drives
Unplugged drives stay searchable, with their folder, size, dates and *last seen*. A reformatted drive
shows up as a new device, and the old one stays.

</td>
<td width="33%" valign="top">

### 🔄 Always current
NTFS drives follow the **USN change journal**, so new files show up within seconds. Other drives are
watched, and **only the folders that changed** are rescanned.

</td>
</tr>
<tr>
<td valign="top">

### 🗄️ Every kind of drive
Internal NTFS disks, USB sticks (FAT32 / exFAT), network shares (`\\nas\media`) and cloud drives like
Google Drive. **Link your other PCs** and search their drives too, even while they're switched off.

</td>
<td valign="top">

### ⌨️ A real query language
`report ext:pdf size:>1mb dm:2025 !draft`: filters, wildcards, regex, OR and NOT. Typing never blocks,
and errors are shown inline.

</td>
<td valign="top">

### 🔒 Private by design
No accounts, no telemetry, no cloud. Linked PCs exchange only file names, encrypted, over your local
network. Other users can't see your profile folder.

</td>
</tr>
</table>

## Screenshots

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="app/docs/screenshots/02-results-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="app/docs/screenshots/02-results-light.png">
  <img src="app/docs/screenshots/02-results-dark.png" alt="Seek window: devices on the left (online, scanning and offline), results with folder, size, modified date and device">
</picture>

<details>
<summary><b>More screenshots</b></summary>
<br>

| | |
|---|---|
| ![Device menu](app/docs/screenshots/03-device-menu-dark.png) | ![Offline result menu](app/docs/screenshots/07-row-menu-offline-dark.png) |
| Rename, rescan or forget a device | Results from offline drives say where the file lived |
| ![Add network share](app/docs/screenshots/04-add-share-light.png) | ![Settings](app/docs/screenshots/05-settings-light.png) |
| Add a NAS share by its path | Settings, in light mode |
| ![Space view](app/docs/screenshots/11-space-dark.png) | ![Space by type](app/docs/screenshots/13-space-types-light.png) |
| Space: what fills a drive | Space: the same drive split by file type |

</details>

## Space

Switch to **Space** in the title bar (or press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd>) to see what fills a
drive. It is computed from the index, so it opens instantly, stays current, and works for offline drives and
your other PCs' drives too.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/space-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/space-light.svg">
  <img src="docs/assets/space-dark.svg" width="860" alt="Space view of drive C: the folder sunburst sweeps in next to a list of the drive's contents, then a click on the Calin ring opens that folder">
</picture>
</div>

- Click a ring (or double-click a row) to open a folder; click the center or press <kbd>Backspace</kbd> to go up.
- **Largest** lists the biggest files below the folder; **By type** splits it into video, pictures, apps and more.
- Right-click: *Show in Explorer*, *Copy path*, or *Search in this folder*.
- Other users' folders are counted but never named: they show as one *Other users* item.

## Decimator

Switch to **Decimator** (or press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd>) to win space back. You see
exactly what goes before anything is removed. Your files go to the Recycle Bin, and **Recently removed** puts them back in
one click. Caches and other things that build up by themselves are deleted for good.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/decimator-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/decimator-light.svg">
  <img src="docs/assets/decimator-dark.svg" width="860" alt="Decimator: a scan finds three groups of duplicate files, then the extra copies turn to dust on their way to the Recycle Bin and 15.6 GB is freed">
</picture>
</div>

- **Duplicates** compares what's inside files, not their names, so renamed copies are found too. Seek suggests
  which copy to keep, selects nothing for you, and remembers what it has read so the next scan only reads
  files that changed. *Scan faster* uses more of the disk while a scan runs.
- **Suggestions** lists what builds up by itself (caches, temporary files, crash dumps), forgotten files and unplayed Steam games.
- **Auto-clean** removes the kinds you switch on, once a week while you're away from the PC. It's off until you choose.
- **Leftovers** finds folders that uninstalled apps left behind, each with how sure Seek is that it's unused.
- **Apps** lists installed programs by size and runs their own uninstaller.
- Every removal lists exactly what will go first, and any item can be protected so it's never offered again.

## Search syntax

| Query | Finds |
|---|---|
| `foo bar` | names containing **foo** *and* **bar** (case-insensitive) |
| `foo \| bar` | names containing **foo** *or* **bar** |
| `!foo` | names **not** containing foo |
| `"exact phrase"` | a literal, spaces included |
| `*.pdf`, `rep?rt` | wildcards (matched against the whole name) |
| `ext:pdf;docx` | by extension |
| `size:>100mb`, `size:1kb..5mb` | by size |
| `dm:2025`, `dm:>2025-06-01`, `dm:today` | by date modified |
| `path:work\clients` | match against the full path instead of the name |
| `regex:^IMG_\d{4}\.jpe?g$` | regular expression on the name |
| `drive:backup` | only one drive |
| `device:laptop` | only one device (one of your linked PCs), or a drive with that name |
| `folder:` · `file:` | only folders · only files |
| `online:` · `offline:` | only connected · only disconnected devices |

Combine them freely, for example `invoice ext:pdf dm:2025 device:nas !draft`.

## Performance

These figures are from a real machine (non-elevated, so drives were indexed with the slower folder walk)
and from synthetic benchmarks. Run them yourself with `seek perf`.

| | Result | Target |
|---|---|---|
| Typical query over **2.8 M** entries | **1.7 – 7.5 ms** | < 50 ms |
| Query `report` over **10 M** synthetic entries | **17.8 ms** | < 50 ms |
| Sort 2 M results by size | 33 ms | |
| Load a 2 M-entry index from disk | 327 ms | < 1 s |
| Index D: (718 k entries, folder walk) | 14 s | |
| Service memory with 2.8 M entries | ~370 MB | |
| New file visible in search (watched drive) | 2–4 s | < 2 s |
| Space: folder sizes of a **2 M**-entry drive | 113 ms (then cached) | < 150 ms |
| Space: open a folder (3 rings) | 0.8 ms | < 20 ms |

## Install

> [!NOTE]
> Seek is in early development. Windows 10/11, 64-bit only.

1. Download `Seek_<version>_x64-setup.exe` from the [latest release](https://github.com/CalinASandu/seek/releases/latest),
   or build it yourself with `.\scripts\build-installer.ps1` (it lands in `target\installer\release\bundle\nsis\`).
2. Run it. It installs Seek for all users and registers the **Seek indexing service**. Windows
   asks for admin rights once.
3. Open **Seek** from the Start menu. Closing the window keeps Seek in the tray.

**Updates:** once a day Seek asks GitHub whether a newer version is out and offers it in the status bar. Nothing is
downloaded or installed until you click **Restart to update**; Windows then asks for admin rights once. Updates are
signed, and Seek refuses any that aren't. Versions up to 0.2.0 can't update themselves: install the next one by hand.

To uninstall, use **Settings → Apps**. The service is removed, and your indexes in `%ProgramData%\Seek`
are kept in case you reinstall.

<details>
<summary><b>Build and run from source</b></summary>
<br>

**Requirements:** Windows 10/11, [Rust](https://rustup.rs) (stable), [Node.js](https://nodejs.org) 20+ and
[pnpm](https://pnpm.io).

```powershell
git clone https://github.com/CalinASandu/seek.git
cd seek
.\Seek.bat               # builds everything on first run, starts the service and opens the window
```

`Seek.bat` asks for admin rights once. Click **Yes** for fast NTFS indexing and live updates. Click **No**
to run without them, which indexes with the slower folder walk and a folder watcher. `Stop Seek.bat`
stops it.

| Task | Command |
|---|---|
| Tests | `cargo test --workspace` · `cd app; pnpm test` |
| Lint | `cargo clippy --workspace --all-targets -- -D warnings` |
| Service + CLI | `cargo build --release -p seek-service -p seek-cli` |
| Window | `cd app; pnpm tauri build --no-bundle` |
| UI with mock data (browser) | `cd app; pnpm dev` → http://localhost:1420 |
| Search from the terminal | `.\target\release\seek.exe remote "ext:pdf" --sort size --desc` |
| Benchmarks | `.\scripts\perf.ps1` (compares with the previous run) |

</details>

## How it works

```mermaid
flowchart LR
    subgraph user["Your session"]
        UI["Seek window<br/><sub>Tauri 2 · React</sub>"]
        SH["Share &amp; cloud-drive scanner<br/><sub>uses your credentials</sub>"]
    end
    subgraph svc["Seek service · LocalSystem"]
        IDX[("Device indexes<br/><sub>one per drive, kept on disk</sub>")]
        Q["Query engine<br/><sub>parallel search</sub>"]
        MFT["NTFS: MFT scan +<br/>USN journal"]
        WALK["Other drives: folder walk +<br/>changed-folder rescans"]
    end
    subgraph other["Your other PC"]
        SVC2["Seek service<br/><sub>its own drives</sub>"]
    end
    UI <-- "named pipe · JSON" --> Q
    SH -- "pushes share indexes" --> IDX
    MFT --> IDX
    WALK --> IDX
    Q --> IDX
    IDX <-- "encrypted LAN sync<br/><sub>Noise · changes only</sub>" --> SVC2
```

- **One service owns every index.** It runs as a Windows service, so it can read the NTFS Master File Table
  directly. This indexes about a million files in seconds without asking for admin rights on every launch.
- **Each device gets its own index file** (`%ProgramData%\Seek\indexes\<device>.seekidx`). An unplugged
  drive just stops getting updates, and its index stays searchable.
- **Live updates:**
  - NTFS drives follow the USN change journal.
  - Every other drive is watched. When something changes, Seek rescans **only the folders that changed**
    and walks any new folders completely. A full rescan only happens if Windows reports that events were
    lost.
- **Network shares** are scanned by the app in your session, because the service can't use your network
  credentials. The app then hands the index to the service.
- **Sync between your PCs:** link two PCs once with a 6-digit code (SPAKE2, so the code can't be guessed
  offline). Each PC then keeps a copy of the other's indexes, sent once in full and afterwards as small change
  batches every minute, over an encrypted, mutually authenticated connection (Noise IK) on your local network.
  PCs find each other with mDNS; up to 5 PCs per group. A copy stays searchable while its PC is off.
- **Privacy:** the service answers only local clients. A client started with *Run as administrator* sees
  every file. Any other client sees everything except other users' profile folders.

<details>
<summary><b>Project layout</b></summary>
<br>

| Path | What |
|---|---|
| `crates/seek-core` | OS-independent core: column index, query parser, parallel search, persistence, device registry |
| `crates/seek-scan` | Windows scanners: volumes, raw MFT reader, USN follower, folder walker, watcher |
| `crates/seek-ipc` | Named-pipe protocol (length-prefixed JSON), client and server |
| `crates/seek-sync` | OS-independent sync: change journal, Noise transport, SPAKE2 pairing, linked PCs, sync session |
| `crates/seek-service` | The indexing service: devices, scans, live updates, access rules, sync with linked PCs |
| `crates/seek-cli` | `seek` command line: scan, query, remote search, benchmarks |
| `app/` | The desktop app: React UI and Tauri backend (tray, shares, settings) |
| `docs/` | Design spec, implementation plan and [current status](docs/NEXT_STEPS.md) |

</details>

## Seek Hub (optional, self-hosted)

PCs on the same network find each other directly. To sync PCs that are never on the same network, run the hub: a
small container (first target: a Raspberry Pi 4) that stores each PC's index encrypted and is reachable only
through a Tailscale Funnel address. The PCs stay the source of truth; the hub never connects out. Setup, the
Tailscale checklist and the commands are in [`docker/README.md`](docker/README.md). One rule worth knowing: `init`
runs while the hub is stopped (the one-shot form is `docker compose run --rm --no-deps seek-hub <command>`, the
entrypoint already is the binary). The image is built on the Pi from binaries cross-compiled on Windows; no Docker
is needed on the PC. Order of a first setup (details in `docker/README.md`):

```powershell
.\scripts\build-hub-image.ps1                    # Windows: docker\dist\{arm64,amd64}\seek-hub
scp -r docker pi@<pi>:seek-hub               # dist/ is git-ignored, so copy the whole folder
```

```sh
# on the Pi, in ~/seek-hub
docker build --build-arg TARGETARCH=arm64 -t ghcr.io/calinasandu/seek-hub:0.1.0 .
mkdir -p data keys tailscale && sudo chown 10001:10001 data keys && sudo chown root:root tailscale
cp .env.example .env                             # then fill in TS_AUTHKEY and SEEK_HUB_PUBLIC
docker run --rm -v "$PWD/data:/data" -v "$PWD/keys:/keys" ghcr.io/calinasandu/seek-hub:0.1.0 init --keys
docker compose up -d && docker compose logs --tail 30 tailscale seek-hub
# optional: hub name, quotas, LAN (after `up`: the hub shares the tailscale container's network)
docker compose stop seek-hub; docker compose run --rm --no-deps seek-hub init; docker compose start seek-hub
openssl s_client -connect seek-hub.<tailnet>.ts.net:443 -servername seek-hub.<tailnet>.ts.net -tls1_3 </dev/null
docker exec seek-hub seek-hub doctor --public    # the certificate can take a few minutes: retry
docker exec -it seek-hub seek-hub link           # once per PC, then: Link a device -> Hub in Seek
docker exec seek-hub seek-hub status
```

A value in `docker/.env` (`SEEK_HUB_PUBLIC`, `SEEK_HUB_LAN`) overrides what `init` saved; leave it empty to use
`init`'s value.

## Roadmap

- [x] Instant search across every local drive, network share and cloud drive
- [x] Offline devices stay searchable
- [x] Live updates (USN journal; changed-folder rescans everywhere else)
- [x] Windows installer with background service
- [x] Updates from inside the app
- [x] Sync between your own PCs on the local network
- [x] Space view: what fills each drive, including offline drives and other PCs
- [x] Decimator: duplicates, leftovers of uninstalled apps and apps, with suggestions and auto-clean
- [x] Optional self-hosted sync hub (Docker + Tailscale Funnel; not yet verified on a Pi)
- [ ] macOS and Linux
- [ ] Content search

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.

<div align="center"><sub>Built with Rust, Tauri and React · a university project</sub></div>
