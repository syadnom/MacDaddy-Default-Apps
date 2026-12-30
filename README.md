# MacDaddy Default Apps

[![Build](https://github.com/syadnom/MacDaddy-Default-Apps/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/syadnom/MacDaddy-Default-Apps/actions/workflows/build.yml)
[![Latest release](https://img.shields.io/github/v/release/syadnom/MacDaddy-Default-Apps)](https://github.com/syadnom/MacDaddy-Default-Apps/releases/latest)

Choose which app opens each file type on your Mac, all in one window.

Set `.mkv` to VLC once and every `.mkv` file opens in VLC. There's no need to dig
through Finder's Get Info panel one file type at a time.

![A list of file types, each with the number of files opened and a menu showing the app that opens it](docs/screenshot.png)

## Features

- **The types you use come first.** Sort by how many files you've opened, or by
  what you opened last.
- **Search by extension, type or app.** An extension that isn't listed appears
  when you type it in full.
- **Finds the exceptions.** "Always Open With" in Finder makes a single file ignore
  the default. After each change, the app finds these files and offers to fix them.
- **Checks its work.** After every change it reads the setting back, and tells you if
  macOS didn't keep it.
- **Feels like part of the Mac.** It uses native controls, follows your accent color
  and dark mode, and works from the keyboard.
- **Private.** It has no account and no tracking. It connects to the internet only to
  ask GitHub about new versions, and you can turn that off.

## Install

Requires macOS 13 or later, on Apple silicon or Intel.

1. Download the `.dmg` from the [latest release](https://github.com/syadnom/MacDaddy-Default-Apps/releases/latest).
2. Open it and drag **MacDaddy Default Apps** to **Applications**.
3. Open the app. macOS blocks it the first time, because it isn't notarized by Apple.
4. Go to **System Settings > Privacy & Security**, scroll down and click **Open Anyway**.

You can also [build it yourself](#build-from-source).

### Updates

Once a day, when you use it, the app asks GitHub whether there's a newer version. If so,
it offers to download it. Quit the app, open the download and drag the new version to
**Applications**. macOS may ask for folder access again.

To check yourself or turn this off, use **Check for Updates…** and **Check for Updates
Automatically** in the app's menu.

## Use

Pick an app from the menu on any row. Choose **Other…** to use an app that doesn't
say it supports that type. Right-click a row to copy its extension or show its app in
Finder.

| Key | Action |
| --- | --- |
| <kbd>⌘F</kbd> | Search |
| <kbd>↓</kbd> | Move from search into the list |
| <kbd>Space</kbd> or <kbd>Return</kbd> | Open the app menu for the selected row |
| <kbd>⌘1</kbd> / <kbd>⌘2</kbd> | Sort by popularity / recent use |
| <kbd>⌘R</kbd> | Refresh |

## Questions

**Why does macOS ask me to confirm each change?**
Recent versions of macOS do this to stop apps from changing defaults without your
knowledge. No app can skip it.

**Why does it ask for access to my folders?**
macOS hides files in Documents, Desktop and Downloads from apps without permission.
With access, the app can count the files you've opened there and find ones pinned to
another app. It reads names, dates and "Always Open With" settings, not contents.
You can say no and still set defaults, then change your mind with
**View > Allow Folder Access…**.

**Why do some extensions share a row?**
macOS treats some extensions, such as `.jpg` and `.jpeg`, as the same type, so they
can't have different defaults.

**Does it run in the background?**
No. Closing the window quits the app, and your choices stay in place.

## Build from source

You need Rust 1.88 or later and the Xcode command line tools.

```sh
git clone https://github.com/syadnom/MacDaddy-Default-Apps.git
cd MacDaddy-Default-Apps
scripts/build-app.sh
```

The app and a `.dmg` appear in `dist/`. Add `--universal` for a build that runs on
both Apple silicon and Intel.

## Contribute

Found a bug or have an idea? [Open an issue](https://github.com/syadnom/MacDaddy-Default-Apps/issues).
For bugs, include your macOS version and the file extension.

The app is written in Rust with AppKit:

| Path | Purpose |
| --- | --- |
| `src/catalog.rs` | Known file types, sorting, search and grouping |
| `src/system.rs` | Launch Services, Spotlight and per-file settings |
| `src/update.rs` | Checking GitHub for new versions |
| `src/ui.rs` | The window |
| `examples/make-icon.rs` | Draws the app icon |

Before you open a pull request, run the same checks as the build:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

`scripts/ui-test.sh` changes the default app for `.txt`, so it's meant for GitHub's
build machines. Pushing a `v*` tag publishes a release.

## License

Copyright © 2026 Daniel Denson. Free software under the
[GNU General Public License](LICENSE), version 3 or later. You may use, change and
share it. If you distribute a modified version, you must share its source code under
the same license.
