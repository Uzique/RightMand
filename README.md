# RightMand

**A launcher that lives on your Right Command key.**

Hold Right ⌘ and press a key to launch or focus an app, open a file, run a
script, open a URL, or step into a nested palette of more shortcuts. Left ⌘
keeps working exactly as it always has: RightMand never intercepts, delays or
swallows it.

RightMand is a small native macOS app written in Rust against Apple's own
frameworks. There is no Electron, no web view, no cross-platform UI toolkit
and no helper process — and no network code at all.

|                         |                                             |
| ----------------------- | ------------------------------------------- |
| Binary                  | about 1.1 MB per architecture, 2.2 MB universal |
| Memory while idle       | about 15 MB                                 |
| CPU while idle          | 0.0 % (no timers, no polling)               |
| Time spent per keystroke | tens of microseconds                       |
| Requires                | macOS 13 or later, Apple silicon or Intel   |

Figures are from a release build on an Apple-silicon Mac; see
[Verifying the numbers](#verifying-the-numbers) to reproduce them.

## How it works

- **Hold Right ⌘.** After a short delay a HUD lists the keys you can press.
  Press one fast enough and the HUD never appears.
- **Press a key.** `S` launches Safari, or brings it to the front if it is
  already running. Only its most recently used window comes forward.
- **Press it again** while the app is frontmost to hide it, cycle its
  windows, or do nothing — your choice, globally or per shortcut.
- **Subpalettes.** A key can open another palette: `M` then `S` for Slack,
  `M` then `W` for WhatsApp. You can roll the keys; you do not have to
  release `M` first. Palettes nest as deep as you like.
- **Backspace** steps back up one level. **Escape**, or releasing Right ⌘,
  cancels.
- **Tapping Right ⌘ alone does nothing** and types nothing.

### What counts as "Right ⌘ held"

RightMand reads the device-level modifier bits that tell the two Command keys
apart. Its layer is active only while Right ⌘ is down **and nothing else is**:
no Left ⌘, no Control, no Option, no Shift, no Fn. The moment any other
modifier joins in, RightMand steps aside until you let go of Right ⌘, so
existing shortcuts such as Right ⌘ + Shift + 4 are unaffected.

Inside the layer:

- a key bound in the current palette is swallowed and acts;
- at the top level, an **unbound** key is passed through untouched and the
  layer is abandoned until you release Right ⌘ — so Right ⌘ + C still copies
  unless you bind `C`;
- inside a subpalette every key is swallowed (an unbound one just beeps), so
  a typo cannot fire a system shortcut by accident.

## Install

RightMand is built from source; there are no prebuilt downloads yet.

```sh
git clone https://github.com/Uzique/RightMand
cd RightMand
rustup target add aarch64-apple-darwin x86_64-apple-darwin
scripts/bundle.sh                 # or: scripts/bundle.sh --native
cp -R dist/RightMand.app /Applications/
open /Applications/RightMand.app
```

You need a Rust toolchain (1.89 or newer) and the Xcode command-line tools.

On first launch RightMand opens its window with an empty list and an **Add an
Application…** button — there are no built-in shortcuts to clean up. macOS
also asks you to allow RightMand under **System Settings → Privacy & Security
→ Accessibility**. That permission is what lets an app swallow keystrokes;
RightMand needs it and nothing else. Until it is granted the window shows a
banner with a button that opens the right pane, the menu bar icon is a warning
triangle, and RightMand starts working by itself a couple of seconds after you
flip the switch.

> **Rebuilding?** An ad-hoc signature is tied to the exact binary, so macOS
> treats each rebuild as a new app and asks for Accessibility again. Run
> `scripts/make-signing-cert.sh` once: it puts a self-signed "RightMand Local
> Signing" certificate in your login keychain, `scripts/bundle.sh` signs with
> it from then on, and the grant survives rebuilds. (Or set
> `CODESIGN_IDENTITY` to a Developer ID.)

## Using it

RightMand lives in the menu bar (a ⌘ icon) and has no Dock icon.

| Menu item                        | What it does                                      |
| -------------------------------- | ------------------------------------------------- |
| Status line                      | On / paused / needs permission / blocked by a password field |
| Edit Shortcuts…                  | Open the list of shortcuts                        |
| Add Shortcut for Current App…    | Bind the app you are in to the next key you press |
| Pause / Resume RightMand         | While paused, Right ⌘ is an ordinary Command key  |
| Launch at Login                  | Registers the app with macOS (`SMAppService`)     |
| Settings… (⌘,)                   | Open the Settings tab                             |
| Export / Import Shortcuts…       | Save or load everything as `.toml` or `.json`     |
| Quit RightMand                   |                                                   |

Opening RightMand again from Finder or Spotlight while it is running opens the
editor.

### The editor

**Shortcuts** lists every shortcut — its key, name and what it opens — with
an inspector beside it. While the list is empty it shows a welcome screen
instead.

- **Add Shortcut**: an application, a file or folder, a shell script, an
  AppleScript, a website or link, or a subpalette. Applications come from a
  picker with a search box: open apps are listed first, each with its icon;
  type a few letters, use ↑ ↓, and press Return.
- **Drag from Finder** onto the list: apps become app shortcuts, `.sh` and
  `.scpt` files become scripts, everything else (folders, documents,
  `.webloc` links) opens with its default app.
- **Drag rows** to reorder them, or onto a subpalette to move them into it.
- The **On** switch turns a shortcut off without deleting it.
- **Remove** a shortcut with the button, the Delete key or a right-click,
  which also offers Duplicate and Turn Off.
- A warning triangle marks shortcuts that share a key with a neighbour (only
  the one higher in the list works) or have no key yet.

**Settings** has the re-press behaviour, the pop-up list's delay (0–1000 ms),
position (centre of the screen under the pointer, top or bottom), icon and
compact toggles, the quick-add key, the shell used for scripts, launch at
login, import/export, and a live view of the Accessibility and Input
Monitoring grants with a button that opens the right pane of System Settings.

### Quick-add

Choose **Add Shortcut for Current App…** from the menu — or set a quick-add
key under Settings and press Right ⌘ + that key — and a small panel names the
app you are in. Press a free key and the app is bound to it. The panel never
activates RightMand, so the app you are assigning stays in front.

## Shortcut types

| Type          | What it does                                                         |
| ------------- | -------------------------------------------------------------------- |
| `app`         | Launches, focuses, or applies the re-press action                    |
| `file`        | Opens a file, folder or project with its default app or one you pick |
| `shell`       | Runs a script through your login shell (`/bin/zsh -lc …`), detached  |
| `applescript` | Runs through `/usr/bin/osascript`, detached                          |
| `url`         | Opens any URL scheme with its default handler                        |
| `subpalette`  | Opens a nested palette                                               |

Scripts never block the keyboard: each runs on its own worker thread.
A shell script reports a non-zero exit in a notification (with the end of its
stderr) unless its mode is `silent`; AppleScript errors are always reported.

Apps and files are remembered by path **and** by a macOS bookmark, and apps by
bundle identifier too, so shortcuts keep working after you move or rename
things. When RightMand notices a file has moved it corrects the stored path.

## Configuration file

Everything lives in one human-readable file:

```
~/Library/Application Support/RightMand/config.toml
```

```toml
version = 1

[settings]
repress = "hide_app"        # or "cycle_windows", "do_nothing"
shell = "/bin/zsh"

[settings.hud]
delay_ms = 150
position = "center"         # or "top_center", "bottom_center"

[[palette.entries]]
key = "s"
name = "Safari"
type = "app"
bundle_id = "com.apple.Safari"
path = "/Applications/Safari.app"

[[palette.entries]]
key = "m"
name = "Messaging"
type = "subpalette"

[[palette.entries.entries]]
key = "s"
name = "Slack"
type = "app"
bundle_id = "com.tinyspeck.slackmacgap"
path = "/Applications/Slack.app"
```

[`assets/example-config.toml`](assets/example-config.toml) is a fully
annotated example of every option; a test keeps it valid. Keys are single
printable characters and refer to what is printed on your keyboard, so they
keep working when a non-Latin input source (Cyrillic, Kana, …) is active and
follow Dvorak or Colemak if that is your Latin layout.

The file is saved atomically and carries a schema version. If RightMand cannot
parse it at start-up, the file is kept as `config.toml.invalid`, RightMand
starts with no shortcuts, and you are told — nothing is overwritten.

## Privacy

RightMand contains no telemetry, no analytics, no update checker, no licence
check and no networking code of any kind. It reads keyboard events to decide
whether a key press is a Right ⌘ chord; it does not record, store or transmit
them. The only files it writes are its configuration and a small log at
`~/Library/Logs/RightMand/rightmand.log` (start-up, permission changes and
failures — never keystrokes).

## Troubleshooting

**Nothing happens when I hold Right ⌘.** Open the menu: the first lines say
why. Usually Accessibility is not granted (or needs re-granting after a
rebuild), RightMand is paused, or another app has *Secure Input* on — a
focused password field, or Terminal's "Secure Keyboard Entry". While Secure
Input is on, macOS withholds keystrokes from every app like RightMand.

**My keyboard has no Right ⌘ key.** RightMand needs one; you can remap another
key to Right Command in System Settings → Keyboard → Keyboard Shortcuts →
Modifier Keys, or with a remapping tool.

**A shortcut I use (Right ⌘ + something) stopped working.** You have bound
that key in the top-level palette. Unbind it, or move the shortcut into a
subpalette.

**Launch at Login is greyed out.** It is only available when running from
`RightMand.app`, not from a bare `cargo run` binary.

Set `RIGHTMAND_LOG=debug` for a more detailed log, and `RIGHTMAND_CONFIG` to
run against a different configuration file.

## Verifying the numbers

```sh
cargo build --release -p rightmand-app
ls -l target/release/rightmand                       # binary size
target/release/rightmand &
vmmap -summary $! | grep 'Physical footprint'        # memory
ps -o %cpu -p $!                                     # idle CPU
```

With `RIGHTMAND_LOG=debug` the log records how many key events the tap has
handled and the slowest it has ever been. [`CONTRIBUTING.md`](CONTRIBUTING.md) describes
`tap_probe`, an end-to-end check that feeds synthetic keystrokes through a
running RightMand and verifies that Left ⌘ chords come out untouched.

## Project layout

```
crates/rightmand-core   portable logic: config, palette tree, key state machine
crates/rightmand-app    the macOS app: event tap, launcher, HUD, editor
assets/                 Info.plist, icon source, example config
scripts/bundle.sh       builds and signs dist/RightMand.app
```

[`ARCHITECTURE.md`](ARCHITECTURE.md) explains how the pieces fit together.

## Licence

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)), or
- MIT licence ([LICENSE-MIT](LICENSE-MIT))

at your option. Contributions are accepted under the same terms.
