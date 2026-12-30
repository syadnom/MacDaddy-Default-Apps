# MacDaddy Default Apps

Choose which app opens each file type, for all of macOS. Set `.mkv` to VLC once
and every `.mkv` file opens in VLC.

It is a small native utility: open it, change what you need, quit. Nothing runs
in the background. It is written in Rust with AppKit, so it uses the system's
own controls and follows your accent color and light or dark mode.

## Using it

- **Popular** sorts by how many files of each type you have opened on this Mac.
  **Recent** sorts by when you last opened one. Both come from Spotlight and
  stay on your Mac. Types you've never opened follow under their own heading, in
  order of general popularity.
- Pick an app from the menu on any row. **Other…** lets you choose an app that
  doesn't say it supports the type.
- Search by extension, type or app. If an extension isn't listed, type it in
  full and it appears. A search looks in the selected category, and offers to
  look in all of them if it finds nothing there.
- Right-click a row to open its app menu, copy the extension or show the app in
  Finder.
- From the keyboard: <kbd>⌘F</kbd> to search, <kbd>↓</kbd> to move into the list,
  and <kbd>Space</kbd> or <kbd>Return</kbd> to open the app menu.

## What "default" covers

- **Every file with the extension.** Documents such as `.pages` can be a plain
  file or a package, which macOS treats as two types. Both are set.
- **Files pinned in Finder.** "Always Open With" on a single file overrides the
  default. After each change the app looks for such files and offers to clear
  the pin.
- **Shared types.** Extensions macOS treats as the same type, such as `.jpg` and
  `.jpeg`, share one row because they can't have different defaults.

Recent versions of macOS ask you to confirm each change. That question comes from
macOS and no app can skip it. After every change the app reads the setting back,
and tells you if macOS didn't keep it.

## Folder access

macOS hides files in Documents, Desktop and Downloads from apps without
permission. On first launch the app offers to ask for it. Without access it still
sets defaults, but leaves those files out of the Popular and Recent order and
can't see whether they are pinned. The title bar says so, and
**View > Allow Folder Access…** turns it on later. Files in other protected
places, such as Mail attachments, are seen only with Full Disk Access.

## Building

Needs macOS 13 or later, Rust 1.88 or later, and the Xcode command line tools.

```sh
scripts/build-app.sh
```

This creates the app and a `.dmg` in `dist/`. Add `--universal` for a build that
runs on both Apple silicon and Intel. Builds are signed ad hoc unless
`CODESIGN_IDENTITY` is set, so on another Mac the first launch must be allowed in
System Settings > Privacy & Security.

Pushing a `v*` tag builds a release on GitHub.

## Code

| Path | Purpose |
| --- | --- |
| `src/catalog.rs` | Known types, sorting, search and grouping. Plain Rust, tested on any system |
| `src/system.rs` | Launch Services, Spotlight and per-file settings |
| `src/ui.rs` | The AppKit window |
| `examples/make-icon.rs` | Draws the app icon |

Run the tests with `cargo test`.
