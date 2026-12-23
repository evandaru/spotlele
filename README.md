<div align="center">

<img src="screenshots/app-icon.png" width="128" height="128" alt="Spotlele app icon">

# Spotlele

A tiny, fast Spotlight replacement for macOS — written in Rust with native AppKit. One keypress opens a frosted-glass search panel for apps, files, calculations, system actions, and your own custom commands, plus clipboard history, an emoji picker, and region screenshots.

</div>

![Spotlele search results](screenshots/search.png)

Spotlele is designed to stay out of the way: the release binary is under 1 MB, idle memory footprint is around 11 MB, and while the panel is closed the app does no indexing, scanning, or periodic background work.

## Features

- **Instant search** — applications first, then an inline calculator, then Documents, Media, Pictures, and Folders, finished with a web-search row. File results come from a lazy in-memory filename index filtered synchronously on every keystroke.
- **System actions with live state** — type `dark`, `sleep`, `shutdown`, `restart`, `bluetooth`, `wifi`, or `mute`. Toggleable actions report their current state right in the result row (“Currently Off — press Enter to turn on”, “Currently Light Mode — press Enter to switch to Dark Mode”, “Currently muted · volume 42%”).
- **Custom commands** — create your own shortcuts in Settings → Commands: websites, files/folders, or scripts, optionally with a global hotkey that runs them without opening the panel.
- **Clipboard history** — text and images with thumbnails; the selected image expands to a full-width preview. Press Enter or ⌘1–⌘9 to copy and auto-paste.
- **Emoji picker** — ~3,000 emoji with keyword search, categories, and a persistent Recents section.
- **Screenshot selection** — capture a screen region to `~/Pictures/Screenshots/` and the clipboard.
- **QuickLook preview** — ⌘Y previews the selected app or file without leaving the panel; arrows move the preview along.
- **Menu-bar extras** — *Memory Usage* lists the largest apps and processes (including CLI tools) with a confirmed force-kill, and *Active Ports* lists listening TCP/UDP endpoints, also with confirmed force-kill.
- **Fully customizable shortcuts** — every global shortcut can be rebound in Settings.

## Screenshots

Type `dark` and the top result toggles Dark Mode, showing the current appearance:

![Dark Mode system action with live state](screenshots/system-dark.png)

System toggles that have a state show it before you commit — here Bluetooth is currently off:

![Bluetooth action showing its current state](screenshots/bluetooth.png)

Emoji picker with a persistent Recents section:

![Emoji picker](screenshots/emoji.png)

Clipboard history with text and image entries:

![Clipboard history](screenshots/clipboard.png)

Settings follow the macOS conventions — grouped cards, hairline separators, and pill switches:

![Settings, General page](screenshots/settings-general.png)

Custom commands are managed in a table with an editor below it:

![Settings, Commands page](screenshots/settings-commands.png)

## Quick start

1. Open `Spotlele.dmg` and drag **Spotlele.app** to Applications.
2. Launch Spotlele from Applications (or Spotlight). On first run it asks for **Accessibility** permission — open “Open System Settings”, find Spotlele under *Privacy & Security → Accessibility*, turn it on, then quit and reopen Spotlele once. Accessibility is required for the global shortcuts and for replacing ⌘Space.
   - The app is signed with a stable identity when available, so the permission survives rebuilds. If you build it yourself without that identity, you may need to re-grant it after replacing the app.
3. Press **⌘Space** (Spotlele opens instead of Spotlight while it is running).
4. Optional: enable **Launch at login** in Settings → General.

> Because Spotlele reads Bluetooth power state for its Bluetooth action, macOS may show a one-time Bluetooth permission prompt the first time you search for Bluetooth. Denying it simply makes the Bluetooth row report its state as unknown; everything else keeps working. You can also disable the Bluetooth action entirely in Settings → System.

## Usage

### Default shortcuts

| Shortcut | Action |
|---|---|
| ⌘Space | Search panel (replaces Spotlight while Spotlele runs) |
| ⌃⌘V | Clipboard history |
| ⌘; | Emoji picker |
| ⌃⌘S | Screenshot selection |
| ⌘Y | QuickLook preview (panel-local, customizable) |

All five can be rebound in Settings → Keyboard Shortcuts. Typing a custom command's hotkey anywhere runs that command directly.

### Search

Results appear in a fixed order: **Applications → system actions/custom commands → Calculator → Documents → Media → Pictures → Folders → Websites**. Each category can be turned off individually in Settings → Search, except Applications.

- **Calculator** — type an expression (`5+5`, `12.5% of 80`) and press Enter to copy the result.
- **Websites** — any query ≥2 characters offers a Google search row.
- **Files** — the filename index is built lazily on your first multi-character file query, lives only in RAM, and is refreshed at most every 15 minutes of searching. It covers documents (including common data formats such as JSON/XML/YAML/SQL), archives, ebooks, and a broad set of audio, video (mp4, mkv, mpeg, mov, webm, …), and image formats (jpg, png, heic, avif, RAW, …). macOS's own index (`mdfind`) complements it for anything the local index missed. Nothing is written to disk, and `~/Library` internals are never indexed.
- **Preview** — ⌘Y opens QuickLook for the selected app/file; ↑/↓ moves the preview; typing, Esc, or ⌘Y again closes it and returns focus to the query with the caret at the end.
- **Dismissal** — Esc, ⌘Space, or clicking away closes the panel and *preserves* your typed query. Activating a result (Enter or click) clears it.

### System actions

Type the keyword and press Enter. Toggleable actions show their live state in the subtitle. Each action can be enabled or disabled in Settings → System.

| Type | Action | Shows |
|---|---|---|
| `shutdown` / `shut down` | Shut down this Mac | — |
| `restart` / `reboot` | Restart this Mac | — |
| `sleep` | Put this Mac to sleep | — |
| `dark`, `dark mode`, `light`, `light mode` | Toggle Dark Mode | Currently Light/Dark |
| `bluetooth`, `bluethoot` | Toggle Bluetooth power | Currently On/Off |
| `wifi`, `wi-fi`, `wireless` | Toggle Wi-Fi | Currently On/Off |
| `mute`, `unmute`, `volume`, `sound` | Toggle output mute | Muted state + volume % |

The Dark Mode action runs your own `~/toggle_dark_mode.sh` when present (so companion customizations such as a Terminal profile switch keep working); otherwise it toggles the system appearance directly.

### Custom commands

Settings → Commands holds a table of your commands plus an editor:

- **Website** — a URL or bare domain (https is assumed when no scheme is given).
- **File** — a file or folder (use **Choose…** to pick one).
- **Script** — an executable file, run with `/bin/bash` (arguments are not passed; the script's name is matched in search).

Give it a name, choose where it goes, optionally **Record hotkey**, then **Save**. Matching commands appear at the top of search results; pressing Enter runs them. The pencil/trash row buttons edit and remove entries. Commands are stored in Spotlele's own defaults (`commands.custom.v1`) on your Mac only.

### Clipboard history

⌃⌘V opens history (up to 50 entries; images up to 10 MB each, max 10 image entries). Hover or arrow to a row — image rows expand to a full-width preview — then press Enter or ⌘1–⌘9 to copy and paste into the previous app. History pauses while “Pause clipboard history” is on in Settings → Clipboard. Recognized entries are deduplicated; copies made by Spotlele itself are not re-recorded.

### Emoji picker

⌘; opens the picker. Empty search shows **Recents** (your 24 most recently used, persisted across launches), then Frequently Used and categories. Type to search by keyword; arrow keys move within the grid; Enter pastes the emoji into the previous app.

### Screenshot selection

⌃⌘S starts region selection. The capture is saved to `~/Pictures/Screenshots/Spotlele-<timestamp>.png`, copied to the clipboard, and added to clipboard history. Esc cancels.

### Menu-bar extras

Click the magnifier in the menu bar:

- **Memory Usage** — a summary block (Memory Used, Compressed, Cached files, Swap used, Pressure) followed by the 15 largest consumers, aggregated per app bundle or per CLI binary. Clicking an entry asks for confirmation before force-killing it (all of its processes, for aggregated entries).
- **Active Ports** — listening TCP and bound UDP endpoints with owning process; clicking one confirms before force-killing that process.
- **Settings…** and **Quit Spotlele**.

Both lists are measured only when the menu opens — nothing is sampled in the background.

### Settings

| Page | Contents |
|---|---|
| General | Launch at login, appearance for Spotlele's own windows (System/Light/Dark) |
| Keyboard Shortcuts | Rebind all five global shortcuts; reset to defaults |
| Clipboard | Pause history, clear history |
| Search | Toggle result categories (Applications is always on) |
| System | Toggle each system action |
| Commands | Manage custom commands (table + editor) |

## Privacy & performance

- **No network access.** Web search simply opens your browser.
- **No disk index.** The file-name index exists only in RAM, is built lazily on the first file query, is capped (60,000 entries), and is never written out.
- **Near-zero idle cost.** With the panel closed there is no indexing or scanning; the only periodic check is the clipboard change counter (0.7 s), which returns immediately when nothing was copied. The file index refreshes only while you search, at most once per 15 minutes.
- **Size.** Release binary ≈ 0.8 MB; idle footprint ≈ 11 MB.

## Building from source

Requirements: macOS 12+, Rust (stable), Xcode Command Line Tools.

```sh
git clone <this-repo> spotlele
cd spotlele
./make-app.sh
```

`make-app.sh` builds the release binary, assembles `Spotlele.app` (Info.plist includes the folder/Bluetooth usage descriptions), signs it, and produces `Spotlele.dmg`. If a signing identity named **Spotlele Dev** exists in your keychain it is used (keeping the Accessibility grant across rebuilds); otherwise the app falls back to ad-hoc signing and you may need to re-grant Accessibility after updating.

For development, `cargo build` produces a debug binary that supports test hooks: `SPOTLELE_SHOW=1` opens the panel at launch, `SPOTLELE_MODE=clipboard|emoji` picks the initial mode, `SPOTLELE_QUERY=…` pre-fills the query, and `SPOTLELE_SETTINGS=1` opens Settings.

Project layout:

```
src/
  main.rs
  core/        config, input (event tap), controller, panel, settings, status menu
  features/    apps, calculator, clipboard, commands, emoji, screenshot, search
```
