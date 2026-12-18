//! The annotated example in `assets/example-config.toml` is documentation;
//! this test keeps it loadable and makes sure it really shows every kind of
//! shortcut it claims to.

use rightmand_core::config::{Config, ConfigFormat, ParseRequest};
use rightmand_core::key::Key;
use rightmand_core::palette::{RepressAction, ScriptSource, ShellMode, Target};

const EXAMPLE: &str = include_str!("../../../assets/example-config.toml");

fn example() -> Config {
    Config::parse(ParseRequest {
        text: EXAMPLE,
        format: ConfigFormat::Toml,
    })
    .expect("the example config parses")
}

#[test]
fn example_config_covers_every_target_type() {
    let config = example();
    let entries = config.palette.all_entries();
    let has = |predicate: fn(&Target) -> bool| entries.iter().any(|entry| predicate(&entry.target));
    assert!(has(|target| matches!(target, Target::App(_))));
    assert!(has(|target| matches!(target, Target::File(_))));
    assert!(has(|target| matches!(target, Target::Shell(_))));
    assert!(has(|target| matches!(target, Target::AppleScript(_))));
    assert!(has(|target| matches!(target, Target::Url(_))));
    assert!(has(|target| matches!(target, Target::Subpalette(_))));
}

#[test]
fn example_config_uses_the_documented_options() {
    let config = example();
    assert_eq!(config.settings.repress, RepressAction::HideApp);
    assert_eq!(config.settings.quick_assign_key, Key::new('='));
    assert_eq!(config.settings.hud.delay_ms, 150);

    let find = |name: &str| {
        config
            .palette
            .all_entries()
            .into_iter()
            .find(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("{name} is in the example"))
            .clone()
    };
    assert!(matches!(
        find("Safari").target,
        Target::App(app) if app.repress == Some(RepressAction::CycleWindows)
    ));
    assert!(matches!(
        find("Notes.txt in TextEdit").target,
        Target::File(file) if file.open_with.is_some()
    ));
    assert!(matches!(
        find("Build Project").target,
        Target::Shell(shell)
            if shell.mode == ShellMode::NotifyOnFailure
                && shell.working_dir.is_some()
                && matches!(shell.source, ScriptSource::Inline(_))
    ));
    assert!(matches!(
        find("Deploy").target,
        Target::Shell(shell) if matches!(shell.source, ScriptSource::File(_))
    ));
    assert!(!find("Parked").enabled);
    assert_eq!(find("Lock Screen").icon.as_deref(), Some("🔒"));
    assert!(
        config.palette.issues().is_empty(),
        "the example has no conflicts"
    );
}

#[test]
fn example_config_survives_a_round_trip_in_both_formats() {
    let config = example();
    for format in [ConfigFormat::Toml, ConfigFormat::Json] {
        let text = config.to_text(format).expect("serialises");
        let again = Config::parse(ParseRequest {
            text: &text,
            format,
        })
        .expect("parses again");
        assert_eq!(
            again.to_text(format).expect("serialises"),
            text,
            "{format:?} round trip is stable"
        );
    }
}
