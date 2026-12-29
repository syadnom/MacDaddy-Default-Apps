# MacDaddy Default Apps

Choose which app opens each file type, for all of macOS. Set `.mkv` to VLC once
and every `.mkv` file opens in VLC.

It is a small native utility: open it, change what you need, quit. Nothing runs
in the background. It is written in Rust with AppKit, so it uses the system's
own controls and follows your accent color and light or dark mode.

## Using it

- **Popular** sorts by how many files of each type you have opened on this Mac.
  **Recent** sorts by when you last opened one. Both come from Spotlight and
  stay on your Mac. Types you've never opened follow, in order of general popularity.
- Pick an app from the menu on any row. **Other…** lets you choose an app that
  doesn't say it supports the type.
- Search by extension, type or app. If an extension isn't listed, type it in
  full and it appears.

## What "default" covers

- **Every type behind an extension.** Several apps can each define their own
  type for the same extension. The app is set for all of them, except where that
  would also change a different extension.
- **Files pinned in Finder.** "Always Open With" on a single file overrides the
  default. After each change the app looks for such files and offers to clear
  the pin. macOS may ask for access to folders like Documents for this.
- **Shared types.** Extensions macOS treats as the same type, such as `.jpg` and
  `.jpeg`, share one row because they can't have different defaults.

macOS may ask you to confirm some changes, such as `.html`, which is tied to
your default browser. After every change the app reads the setting back, and
tells you if macOS didn't keep it.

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
