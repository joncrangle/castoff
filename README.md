# ⛵ Castoff

A native macOS app that copies your downloaded Apple Podcasts episodes to an external drive or Digital Audio Player (DAP).

![Demo](./assets/demo.gif)

> [!IMPORTANT]
> macOS only: Castoff reads the local macOS Podcasts database.

## Features

- 🔄 **Sync** selected episodes to an external drive. Progress shows in the window while you keep browsing, and Castoff checks there is room before it starts.
- 🔎 **Search and filter**: find episodes by title or show, hide what is already on the drive, or select every new episode in one click.
- 🗑️ **Manage the drive**: see what is already on it and delete what you have finished.
- ⏏️ **Eject** the drive from the toolbar, or from the notice when a sync finishes.
- 💾 **Drive detection**: notices drives as they are plugged in, and selects your favourite automatically.
- 📥 **Stays current**: new downloads in Apple Podcasts show up without a refresh, and your selection survives reloads.
- 🏷️ **Device-friendly files**: MP3 tags that keep the artwork and chapters, and file names that are safe on FAT32/exFAT.
- 🎨 **16 themes**, light and dark, with **System** following your Mac's appearance; a full menu bar and keyboard shortcuts for everything.

## Using Castoff

Click an episode to select it, and shift-click to select a range. Right-click a row to sync or delete just that episode, select a whole show, or show the file in Finder. Start typing to search. The bar at the bottom shows how much space the drive has and what your selection will use. Every action is also in the menu bar.

| Action | Keys |
| --- | --- |
| Move / extend selection | `↑` `↓` / `⇧↑` `⇧↓` |
| Select / select all / deselect all | `Space` / `⌘A` / `⌘⇧A` |
| Switch list | `←` `→` |
| Search / clear search | type, or `⌘F` / `Esc` |
| Sync selected | `⌘↩` (or `↩` in the library) |
| Delete selected from drive | `⌘⌫` (or `⌫` in the drive list) |
| Choose drive / eject | `⌘D` / `⌘E` |
| Refresh | `⌘R` |
| Cancel sync | `⌘.` |
| Theme / activity log | `⌘,` / `⌘L` |

Castoff notices new downloads and drives being plugged in on its own, and asks before quitting mid-sync. If it can't read the Podcasts library, the library list says why and opens the Full Disk Access setting for you.

## Installation

### Homebrew

```bash
brew tap joncrangle/tap
brew install --cask castoff
```

### Mise

```bash
mise bootstrap packages use -g brew-cask:joncrangle/tap/castoff
```

mise reads third-party taps with Ruby 3 or newer, so one must be on your `PATH` (for example `mise use -g ruby`); the Ruby that ships with macOS is too old.

### Download

Get `Castoff.app` from the [latest release](https://github.com/joncrangle/castoff/releases). Castoff is not notarized, so macOS blocks a downloaded copy the first time. Open it once, then choose **Open Anyway** under System Settings → Privacy & Security, or run:

```bash
xattr -dr com.apple.quarantine /Applications/Castoff.app
```

## Development

Requires [Rust](https://rustup.rs) and [`just`](https://github.com/casey/just).

```bash
git clone https://github.com/joncrangle/castoff.git
cd castoff
just demo         # Run with made-up data; touches nothing real
just start        # Run against your Podcasts library and drives
just full-check   # Check, lint and test
just install      # Build Castoff.app and copy it to /Applications
just --list       # Show all commands
```

Built with [Rune](https://github.com/anomalyco/rune).

## License

[GPL-3.0](./LICENSE)
