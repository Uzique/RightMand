# Contributing to RightMand

Thanks for your interest. RightMand is a small project with a narrow brief:
do one thing — a launcher layer on the Right Command key — and be impossible
to notice when you are not using it. Changes that keep it small, fast and
predictable are very welcome.

## Getting set up

You need macOS 13 or later, the Xcode command-line tools and a Rust toolchain
(1.89 or newer; `rustup` recommended).

```sh
cargo build                      # debug build of everything
cargo test --workspace           # unit, scenario, exhaustive and soak tests
cargo run -p rightmand-app       # run the app from the terminal
scripts/bundle.sh --native       # build dist/RightMand.app for this Mac
```

A binary started from a terminal inherits the *terminal's* Accessibility
permission, which is convenient during development: grant it to your terminal
once and every rebuild works. `RightMand.app` with an ad-hoc signature must be
re-granted after each rebuild; run `scripts/make-signing-cert.sh` once and
`scripts/bundle.sh` signs with a local certificate that keeps the grant.

Use `RIGHTMAND_CONFIG=/some/scratch/config.toml` so experiments do not touch
your real configuration, and `RIGHTMAND_LOG=debug` for a chattier log.

## Before you open a pull request

CI runs exactly these, and they must pass:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
scripts/bundle.sh                # universal release build, signed
```

The workspace also has to build with the minimum supported Rust version
(`rust-version` in `Cargo.toml`); CI checks that too.

## Testing what tests cannot reach

Two development tools cover the parts unit tests cannot.

### `tap_probe` — the event tap, end to end

`crates/rightmand-app/examples/tap_probe.rs` posts synthetic key sequences
into your session and observes, from a listen-only tap placed after
RightMand's, which events survive. It checks that Left ⌘ chords pass through
untouched, that Right ⌘ chords are swallowed (including their auto-repeats
and key-ups) and that their targets actually run.

```sh
dir=$(mktemp -d)
cargo run -p rightmand-app --example tap_probe -- --write-config "$dir"
RIGHTMAND_CONFIG="$dir/config.toml" cargo run -p rightmand-app &
sleep 2
cargo run -p rightmand-app --example tap_probe -- "$dir"
```

Keep your hands off the keyboard for the two seconds it runs. **Run it for any
change to `event_tap.rs`, `keymap.rs` or `state_machine.rs`.**
`tap_probe --chord <keycode>` presses a single Right ⌘ chord, which is handy
for exercising one shortcut (a launch, a window cycle) by hand.

### Snapshots — the UI, without a screen

Debug builds can render the HUD, the quick-add panel, both editor tabs, the
editor's warning banners and the application picker to PNG files and exit (use a config with no
entries to see the welcome screen):

```sh
dir=$(mktemp -d)
cp assets/example-config.toml "$dir/config.toml"
RIGHTMAND_SNAPSHOT_DIR="$dir" RIGHTMAND_CONFIG="$dir/config.toml" \
    cargo run -p rightmand-app
open "$dir"
```

The views are drawn off screen, so no Screen Recording permission is needed. Attach before/after images to UI pull requests. (Behind-window
blur is not captured, so materials look flat.)

### Still manual

Please try these by hand when you touch the relevant code; nothing automated
covers them yet:

- window cycling (`launcher.rs`) with an app that has several windows;
- failure notifications (`notify.rs`), which need the bundled app;
- Launch at Login (`login_item.rs`), likewise;
- drag and drop in the editor, and the quick-add panel's key capture.

## Ground rules

### The hot path is sacred

The event tap callback (`macos/event_tap.rs`) and everything it calls
(`Keymap::resolve`, `StateMachine::handle`, `PaletteIndex::lookup`) must not
block, do I/O, log, touch AppKit, or allocate on the common path. If a feature
seems to need any of that, it belongs on the main thread, reached through an
`Effect`.

New keystroke behaviour goes into `rightmand-core`'s state machine with tests
— a scenario test for the rule, and an invariant in the auditor if it is a
safety property. The exhaustive and soak tests will then check it against
hundreds of thousands of event sequences.

### Left Command is not ours

No change may cause an event to be consumed, delayed or modified while Left ⌘
is held, or when Right ⌘ is accompanied by any other modifier. RightMand never
synthesises or rewrites events; it returns each one untouched or swallows it.

### No network, no telemetry

RightMand makes no network connections and collects nothing. Pull requests
adding analytics, crash reporting, update checks or licence checks will be
declined, however well-intentioned.

### Dependencies

The app links Apple's frameworks through the `objc2` crates, plus `serde`,
`toml`, `serde_json` and `log`. New dependencies need a strong reason; UI
toolkits, web views and async runtimes are out of scope. C APIs that `objc2`
does not cover are declared in `macos/ffi.rs` and nowhere else.

### `unsafe`

`rightmand-core` forbids it. In `rightmand-app`, every `unsafe` block carries
a `// SAFETY:` comment saying why it is sound (Clippy enforces this), and
safe wrappers keep it out of the UI logic where practical.

### Code style

- `rustfmt` defaults; Clippy clean with `-D warnings`.
- **One parameter per function.** A function that needs more than one input
  takes a request struct named after it (`OpenAppRequest` for `open_app`),
  holding borrowed or owned fields as appropriate. Values that always travel
  together get their own type instead of being passed side by side, and a
  value that can be derived from another is not passed alongside it. This
  keeps call sites self-describing and signatures stable. (Trait methods and
  Objective-C callbacks keep the signatures their protocols dictate.)
- **Add new functions at the end** of an `impl` or module rather than between
  existing ones, and do not reorder existing items; diffs stay small and
  reviewable. New fields and constants join the existing block at the top.
- Decisions go in pure functions (`editor_model.rs`, `HudModel`,
  `IconSpec`), views only lay them out. If a rule can be unit-tested without
  a window, write it that way.
- Doc comments on public items say what and why; avoid restating the code.

## Reporting bugs

Please include your macOS version, Mac model, keyboard (built-in or external,
and its layout), the relevant part of `config.toml`, and
`~/Library/Logs/RightMand/rightmand.log`. The log never contains keystrokes.

For anything that looks like a security problem — in particular any way to
make RightMand swallow or leak keystrokes it should not — please report it
privately to the maintainers rather than in a public issue.

## Licence

By contributing you agree that your contribution is dual-licensed under the
MIT licence and the Apache License 2.0, the same terms as the project, without
any additional terms or conditions.
