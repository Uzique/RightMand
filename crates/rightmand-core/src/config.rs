//! The versioned on-disk configuration: schema, import/export, atomic save.
//!
//! The same schema is read and written as TOML (the native format, pleasant
//! to edit by hand) and JSON (for scripting and interchange). Which one is
//! used is decided purely by the file extension.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::key::Key;
use crate::palette::{BuildIndexRequest, Palette, PaletteIndex, RepressAction};

/// The schema version this build reads and writes.
pub const CURRENT_VERSION: u32 = 1;

/// Default HUD show delay.
pub const HUD_DELAY_DEFAULT_MS: u32 = 150;
/// Longest HUD show delay the UI and the loader accept.
pub const HUD_DELAY_MAX_MS: u32 = 1000;
/// The shell used when none is configured.
pub const DEFAULT_SHELL: &str = "/bin/zsh";

/// Where the HUD appears.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudPosition {
    /// Centre of the screen the mouse cursor is on.
    #[default]
    Center,
    /// Upper third of that screen.
    TopCenter,
    /// Lower third of that screen.
    BottomCenter,
}

impl HudPosition {
    /// Every variant, in the order the UI lists them.
    pub const ALL: [HudPosition; 3] = [
        HudPosition::Center,
        HudPosition::TopCenter,
        HudPosition::BottomCenter,
    ];

    /// Human-readable label.
    pub fn label(self) -> &'static str {
        match self {
            HudPosition::Center => "Center",
            HudPosition::TopCenter => "Top Center",
            HudPosition::BottomCenter => "Bottom Center",
        }
    }
}

/// HUD appearance and timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudSettings {
    /// How long Right ⌘ must be held before the HUD fades in, in
    /// milliseconds (`0..=1000`). Chords faster than this never flash it.
    pub delay_ms: u32,
    /// Where the HUD appears.
    pub position: HudPosition,
    /// Show app and file icons next to each entry.
    pub show_icons: bool,
    /// Use tighter rows.
    pub compact: bool,
}

impl Default for HudSettings {
    fn default() -> Self {
        HudSettings {
            delay_ms: HUD_DELAY_DEFAULT_MS,
            position: HudPosition::default(),
            show_icons: true,
            compact: false,
        }
    }
}

/// Global preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// What pressing an app's shortcut does when that app is already
    /// frontmost. Individual app entries may override it.
    pub repress: RepressAction,
    /// Login shell used to run shell-script targets (`<shell> -lc …`).
    pub shell: String,
    /// Key that, pressed with Right ⌘ at the root palette, opens the
    /// quick-assign recorder for the frontmost app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quick_assign_key: Option<Key>,
    /// HUD appearance and timing.
    pub hud: HudSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            repress: RepressAction::default(),
            shell: DEFAULT_SHELL.to_owned(),
            quick_assign_key: None,
            hud: HudSettings::default(),
        }
    }
}

/// A serialisation format, chosen by file extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConfigFormat {
    /// `.toml` — the native format.
    Toml,
    /// `.json`.
    Json,
}

impl ConfigFormat {
    /// The format implied by a path's extension, if recognised.
    pub fn from_path(path: &Path) -> Option<ConfigFormat> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "toml" => Some(ConfigFormat::Toml),
            "json" => Some(ConfigFormat::Json),
            _ => None,
        }
    }

    /// The canonical file extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            ConfigFormat::Toml => "toml",
            ConfigFormat::Json => "json",
        }
    }
}

/// Parameters of [`Config::parse`].
#[derive(Clone, Copy, Debug)]
pub struct ParseRequest<'a> {
    /// The document text.
    pub text: &'a str,
    /// Its format.
    pub format: ConfigFormat,
}

/// Why a config could not be read or written.
#[derive(Debug)]
pub enum ConfigError {
    /// The file could not be read or written.
    Io(io::Error),
    /// The text is not a valid config in the stated format.
    Parse {
        /// The format that was attempted.
        format: ConfigFormat,
        /// The parser's message.
        message: String,
    },
    /// The config could not be serialised.
    Serialize(String),
    /// The config was written by a newer RightMand.
    UnsupportedVersion {
        /// The version found in the file.
        found: u32,
    },
    /// The file extension is neither `.toml` nor `.json`.
    UnknownFormat(PathBuf),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io(error) => write!(f, "{error}"),
            ConfigError::Parse { format, message } => {
                write!(f, "invalid {} config: {message}", format.extension())
            }
            ConfigError::Serialize(message) => write!(f, "could not serialise config: {message}"),
            ConfigError::UnsupportedVersion { found } => write!(
                f,
                "config version {found} is not supported by this version of RightMand \
                 (which understands versions 1 to {CURRENT_VERSION})"
            ),
            ConfigError::UnknownFormat(path) => write!(
                f,
                "{}: unrecognised config format, expected .toml or .json",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for ConfigError {
    fn from(error: io::Error) -> Self {
        ConfigError::Io(error)
    }
}

/// The whole configuration file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// Schema version; see [`CURRENT_VERSION`].
    #[serde(default = "current_version")]
    pub version: u32,
    /// Global preferences.
    #[serde(default)]
    pub settings: Settings,
    /// The root palette.
    #[serde(default)]
    pub palette: Palette,
}

fn current_version() -> u32 {
    CURRENT_VERSION
}

impl Default for Config {
    fn default() -> Self {
        Config {
            version: CURRENT_VERSION,
            settings: Settings::default(),
            palette: Palette::default(),
        }
    }
}

/// Reads just the version, so a file from the future is rejected with a clear
/// message instead of an unrelated schema error.
#[derive(Deserialize)]
struct VersionProbe {
    version: Option<u32>,
}

impl Config {
    /// Parses a config document, checking its version and normalising
    /// out-of-range values.
    pub fn parse(req: ParseRequest<'_>) -> Result<Config, ConfigError> {
        let parse_error = |message: String| ConfigError::Parse {
            format: req.format,
            message,
        };
        let probe: VersionProbe = match req.format {
            ConfigFormat::Toml => {
                toml::from_str(req.text).map_err(|error| parse_error(error.to_string()))?
            }
            ConfigFormat::Json => {
                serde_json::from_str(req.text).map_err(|error| parse_error(error.to_string()))?
            }
        };
        let found = probe.version.unwrap_or(CURRENT_VERSION);
        if found == 0 || found > CURRENT_VERSION {
            return Err(ConfigError::UnsupportedVersion { found });
        }

        let mut config: Config = match req.format {
            ConfigFormat::Toml => {
                toml::from_str(req.text).map_err(|error| parse_error(error.to_string()))?
            }
            ConfigFormat::Json => {
                serde_json::from_str(req.text).map_err(|error| parse_error(error.to_string()))?
            }
        };
        config.normalize();
        Ok(config)
    }

    /// Serialises the config.
    pub fn to_text(&self, format: ConfigFormat) -> Result<String, ConfigError> {
        match format {
            ConfigFormat::Toml => toml::to_string_pretty(self)
                .map_err(|error| ConfigError::Serialize(error.to_string())),
            ConfigFormat::Json => serde_json::to_string_pretty(self)
                .map(|mut text| {
                    text.push('\n');
                    text
                })
                .map_err(|error| ConfigError::Serialize(error.to_string())),
        }
    }

    /// Reads a config file; the format follows the extension.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let format = ConfigFormat::from_path(path)
            .ok_or_else(|| ConfigError::UnknownFormat(path.to_owned()))?;
        let text = fs::read_to_string(path)?;
        Config::parse(ParseRequest {
            text: &text,
            format,
        })
    }

    /// Writes the config atomically; the format follows the extension.
    ///
    /// The document is written to a temporary file in the destination
    /// directory, flushed to disk, and renamed over the destination, so a
    /// crash or power loss leaves either the old file or the new one — never
    /// a truncated mix.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let format = ConfigFormat::from_path(path)
            .ok_or_else(|| ConfigError::UnknownFormat(path.to_owned()))?;
        let text = self.to_text(format)?;

        let directory = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
            _ => PathBuf::from("."),
        };
        fs::create_dir_all(&directory)?;
        let file_name = path
            .file_name()
            .ok_or_else(|| ConfigError::UnknownFormat(path.to_owned()))?
            .to_string_lossy();
        let temporary = directory.join(format!(".{file_name}.{}.tmp", std::process::id()));

        let written = write_durably(DurableWrite {
            path: &temporary,
            text: &text,
        })
        .and_then(|()| fs::rename(&temporary, path));
        if let Err(error) = written {
            // Best effort: the temporary file is only litter at this point.
            let _ = fs::remove_file(&temporary);
            return Err(ConfigError::Io(error));
        }
        Ok(())
    }

    /// Brings loaded values into their valid ranges.
    pub fn normalize(&mut self) {
        self.version = CURRENT_VERSION;
        self.settings.hud.delay_ms = self.settings.hud.delay_ms.min(HUD_DELAY_MAX_MS);
        if self.settings.shell.trim().is_empty() {
            self.settings.shell = DEFAULT_SHELL.to_owned();
        }
    }

    /// Compiles the palette for the state machine.
    pub fn build_index(&self) -> PaletteIndex {
        PaletteIndex::build(BuildIndexRequest {
            palette: &self.palette,
            quick_assign_key: self.settings.quick_assign_key,
        })
    }
}

/// The default config location under a home directory:
/// `~/Library/Application Support/RightMand/config.toml`.
pub fn default_config_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Application Support")
        .join("RightMand")
        .join("config.toml")
}

struct DurableWrite<'a> {
    path: &'a Path,
    text: &'a str,
}

fn write_durably(req: DurableWrite<'_>) -> io::Result<()> {
    let mut file = File::create(req.path)?;
    file.write_all(req.text.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{
        AppRef, AppTarget, AppleScriptTarget, BookmarkedPath, Entry, FileTarget, NewEntryRequest,
        ScriptSource, ShellMode, ShellTarget, SubpaletteTarget, Target, UrlTarget,
    };

    fn key(c: char) -> Option<Key> {
        Key::new(c)
    }

    fn entry(req: (char, &str, Target)) -> Entry {
        Entry::new(NewEntryRequest {
            key: key(req.0),
            name: req.1.to_owned(),
            target: req.2,
        })
    }

    /// One entry of every target type, with every optional field populated.
    fn kitchen_sink() -> Config {
        let app = Target::App(AppTarget {
            app: AppRef {
                bundle_id: Some("com.apple.Safari".to_owned()),
                location: BookmarkedPath {
                    path: "/Applications/Safari.app".to_owned(),
                    bookmark: Some("Ym9va21hcms=".to_owned()),
                },
            },
            repress: Some(RepressAction::CycleWindows),
        });
        let file = Target::File(FileTarget {
            location: BookmarkedPath {
                path: "/Users/me/Projects/api".to_owned(),
                bookmark: Some("Zm9sZGVy".to_owned()),
            },
            open_with: Some(AppRef {
                bundle_id: Some("com.jetbrains.rider".to_owned()),
                location: BookmarkedPath::from_path("/Applications/Rider.app"),
            }),
        });
        let shell_inline = Target::Shell(ShellTarget {
            source: ScriptSource::Inline("echo \"hi\"\nexit 3\n".to_owned()),
            mode: ShellMode::Silent,
            working_dir: Some("/tmp".to_owned()),
        });
        let shell_file = Target::Shell(ShellTarget {
            source: ScriptSource::File(BookmarkedPath::from_path("/Users/me/bin/deploy.sh")),
            mode: ShellMode::NotifyOnFailure,
            working_dir: None,
        });
        let applescript = Target::AppleScript(AppleScriptTarget {
            source: ScriptSource::Inline("tell application \"Music\" to playpause".to_owned()),
        });
        let url = Target::Url(UrlTarget {
            url: "https://example.com/?q=1".to_owned(),
        });
        let mut disabled = entry(('x', "Disabled", url.clone()));
        disabled.enabled = false;
        let mut nested = entry((
            'n',
            "Nested",
            Target::Subpalette(SubpaletteTarget {
                entries: vec![
                    entry(('u', "URL", url)),
                    entry((
                        'd',
                        "Deeper",
                        Target::Subpalette(SubpaletteTarget {
                            entries: vec![entry(('a', "Script", applescript))],
                        }),
                    )),
                ],
            }),
        ));
        nested.icon = Some("💬".to_owned());

        Config {
            version: CURRENT_VERSION,
            settings: Settings {
                repress: RepressAction::DoNothing,
                shell: "/opt/homebrew/bin/fish".to_owned(),
                quick_assign_key: key('='),
                hud: HudSettings {
                    delay_ms: 275,
                    position: HudPosition::TopCenter,
                    show_icons: false,
                    compact: true,
                },
            },
            palette: Palette {
                entries: vec![
                    entry(('s', "Safari", app)),
                    entry(('p', "API Project", file)),
                    entry(('1', "Inline", shell_inline)),
                    entry(('2', "Deploy", shell_file)),
                    disabled,
                    nested,
                ],
            },
        }
    }

    /// Entry ids are runtime-only, so equality is checked on the serialised
    /// form.
    fn assert_same(req: (&Config, &Config)) {
        assert_eq!(
            req.0.to_text(ConfigFormat::Json).unwrap(),
            req.1.to_text(ConfigFormat::Json).unwrap()
        );
    }

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rightmand-core-{name}-{}-{}",
            std::process::id(),
            crate::palette::EntryId::fresh().as_u64()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn toml_round_trip_preserves_everything() {
        let config = kitchen_sink();
        let text = config.to_text(ConfigFormat::Toml).unwrap();
        let parsed = Config::parse(ParseRequest {
            text: &text,
            format: ConfigFormat::Toml,
        })
        .unwrap_or_else(|error| panic!("{error}\n---\n{text}"));
        assert_same((&config, &parsed));
        assert_eq!(parsed.to_text(ConfigFormat::Toml).unwrap(), text);
    }

    #[test]
    fn json_round_trip_preserves_everything() {
        let config = kitchen_sink();
        let text = config.to_text(ConfigFormat::Json).unwrap();
        let parsed = Config::parse(ParseRequest {
            text: &text,
            format: ConfigFormat::Json,
        })
        .unwrap();
        assert_same((&config, &parsed));
    }

    #[test]
    fn toml_and_json_agree() {
        let config = kitchen_sink();
        let toml_text = config.to_text(ConfigFormat::Toml).unwrap();
        let via_toml = Config::parse(ParseRequest {
            text: &toml_text,
            format: ConfigFormat::Toml,
        })
        .unwrap();
        let json_text = via_toml.to_text(ConfigFormat::Json).unwrap();
        let via_json = Config::parse(ParseRequest {
            text: &json_text,
            format: ConfigFormat::Json,
        })
        .unwrap();
        assert_same((&config, &via_json));
    }

    #[test]
    fn parsing_assigns_distinct_ids() {
        let text = kitchen_sink().to_text(ConfigFormat::Toml).unwrap();
        let parsed = Config::parse(ParseRequest {
            text: &text,
            format: ConfigFormat::Toml,
        })
        .unwrap();
        let entries = parsed.palette.all_entries();
        let ids: std::collections::BTreeSet<_> = entries.iter().map(|entry| entry.id).collect();
        assert_eq!(ids.len(), entries.len());
    }

    #[test]
    fn hand_written_toml_is_accepted() {
        let text = r#"
            version = 1

            [settings]
            repress = "cycle_windows"

            [settings.hud]
            delay_ms = 0

            [[palette.entries]]
            key = "S"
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
            path = "/Applications/Slack.app"
            repress = "hide_app"

            [[palette.entries.entries]]
            key = "g"
            name = "Standup"
            enabled = false
            type = "url"
            url = "https://meet.example.com/standup"

            [[palette.entries]]
            key = "b"
            name = "Build"
            type = "shell"
            script = "make -C ~/src/app"
            mode = "silent"

            [[palette.entries]]
            key = "n"
            name = "Notes"
            type = "file"
            path = "/Users/me/notes"
            open_with = { bundle_id = "com.apple.TextEdit", path = "/System/Applications/TextEdit.app" }

            [[palette.entries]]
            key = "p"
            name = "Play/Pause"
            type = "applescript"
            script_file = { path = "/Users/me/Scripts/playpause.scpt" }
        "#;
        let config = Config::parse(ParseRequest {
            text,
            format: ConfigFormat::Toml,
        })
        .unwrap();

        assert_eq!(config.settings.repress, RepressAction::CycleWindows);
        assert_eq!(config.settings.hud.delay_ms, 0);
        assert!(config.settings.hud.show_icons, "unset fields keep defaults");
        assert_eq!(config.settings.shell, DEFAULT_SHELL);

        let root = &config.palette.entries;
        assert_eq!(root.len(), 5);
        assert_eq!(root[0].key, key('s'), "keys are case-insensitive");
        assert!(root[0].enabled);
        let Target::Subpalette(messaging) = &root[1].target else {
            panic!("expected a subpalette");
        };
        assert_eq!(messaging.entries.len(), 2);
        let Target::App(slack) = &messaging.entries[0].target else {
            panic!("expected an app");
        };
        assert_eq!(slack.app.bundle_id, None);
        assert_eq!(slack.repress, Some(RepressAction::HideApp));
        assert!(!messaging.entries[1].enabled);
        let Target::Shell(build) = &root[2].target else {
            panic!("expected a shell script");
        };
        assert_eq!(
            build.source,
            ScriptSource::Inline("make -C ~/src/app".to_owned())
        );
        assert_eq!(build.mode, ShellMode::Silent);
        let Target::File(notes) = &root[3].target else {
            panic!("expected a file");
        };
        let open_with = notes.open_with.as_ref().unwrap();
        assert_eq!(open_with.bundle_id.as_deref(), Some("com.apple.TextEdit"));
        let Target::AppleScript(play) = &root[4].target else {
            panic!("expected an AppleScript");
        };
        assert_eq!(
            play.source,
            ScriptSource::File(BookmarkedPath::from_path(
                "/Users/me/Scripts/playpause.scpt"
            ))
        );
    }

    #[test]
    fn empty_document_is_a_default_config() {
        for format in [ConfigFormat::Toml, ConfigFormat::Json] {
            let text = match format {
                ConfigFormat::Toml => "",
                ConfigFormat::Json => "{}",
            };
            let config = Config::parse(ParseRequest { text, format }).unwrap();
            assert_eq!(config, Config::default());
        }
    }

    #[test]
    fn newer_and_zero_versions_are_rejected() {
        for found in [0, CURRENT_VERSION + 1, 999] {
            let text = format!("version = {found}\nfuture_field = true\n");
            let error = Config::parse(ParseRequest {
                text: &text,
                format: ConfigFormat::Toml,
            })
            .unwrap_err();
            assert!(
                matches!(error, ConfigError::UnsupportedVersion { found: f } if f == found),
                "{error}"
            );
            assert!(error.to_string().contains(&found.to_string()));
        }
    }

    #[test]
    fn malformed_documents_report_their_format() {
        let bad_toml = Config::parse(ParseRequest {
            text: "version = ",
            format: ConfigFormat::Toml,
        })
        .unwrap_err();
        assert!(bad_toml.to_string().starts_with("invalid toml config"));
        let bad_json = Config::parse(ParseRequest {
            text: "{",
            format: ConfigFormat::Json,
        })
        .unwrap_err();
        assert!(bad_json.to_string().starts_with("invalid json config"));
    }

    #[test]
    fn unknown_target_type_and_bad_key_are_errors() {
        let unknown_type = r#"
            [[palette.entries]]
            name = "Mystery"
            type = "teleport"
        "#;
        assert!(Config::parse(ParseRequest {
            text: unknown_type,
            format: ConfigFormat::Toml
        })
        .is_err());
        let bad_key = r#"
            [[palette.entries]]
            key = "ab"
            name = "Two letters"
            type = "url"
            url = "https://example.com"
        "#;
        let error = Config::parse(ParseRequest {
            text: bad_key,
            format: ConfigFormat::Toml,
        })
        .unwrap_err();
        assert!(
            error.to_string().contains("invalid shortcut key"),
            "{error}"
        );
    }

    #[test]
    fn normalize_clamps_delay_and_restores_shell() {
        let text = "[settings]\nshell = \"  \"\n[settings.hud]\ndelay_ms = 60000\n";
        let config = Config::parse(ParseRequest {
            text,
            format: ConfigFormat::Toml,
        })
        .unwrap();
        assert_eq!(config.settings.hud.delay_ms, HUD_DELAY_MAX_MS);
        assert_eq!(config.settings.shell, DEFAULT_SHELL);
    }

    #[test]
    fn format_follows_extension() {
        let format = |name: &str| ConfigFormat::from_path(Path::new(name));
        assert_eq!(format("a/config.toml"), Some(ConfigFormat::Toml));
        assert_eq!(format("a/config.TOML"), Some(ConfigFormat::Toml));
        assert_eq!(format("export.json"), Some(ConfigFormat::Json));
        assert_eq!(format("export.yaml"), None);
        assert_eq!(format("export"), None);
        assert_eq!(ConfigFormat::Toml.extension(), "toml");
        assert_eq!(ConfigFormat::Json.extension(), "json");
    }

    #[test]
    fn save_and_load_round_trip_in_both_formats() {
        let dir = scratch_dir("roundtrip");
        let config = kitchen_sink();
        for name in ["nested/dir/config.toml", "export.json"] {
            let path = dir.join(name);
            config.save(&path).unwrap();
            let loaded = Config::load(&path).unwrap();
            assert_same((&config, &loaded));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_replaces_existing_file_and_leaves_no_temporaries() {
        let dir = scratch_dir("atomic");
        let path = dir.join("config.toml");
        Config::default().save(&path).unwrap();
        let config = kitchen_sink();
        config.save(&path).unwrap();
        assert_same((&config, &Config::load(&path).unwrap()));

        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|item| item.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, [std::ffi::OsString::from("config.toml")]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_save_keeps_the_previous_file() {
        let dir = scratch_dir("failed-save");
        // The destination is a non-empty directory, so the final rename fails.
        let path = dir.join("config.toml");
        fs::create_dir_all(path.join("occupied")).unwrap();
        let error = kitchen_sink().save(&path).unwrap_err();
        assert!(matches!(error, ConfigError::Io(_)), "{error}");
        assert!(path.join("occupied").is_dir());
        let leftovers = fs::read_dir(&dir).unwrap().count();
        assert_eq!(leftovers, 1, "the temporary file must be cleaned up");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unknown_extension_is_refused_for_load_and_save() {
        let path = Path::new("/nonexistent/config.yaml");
        assert!(matches!(
            Config::load(path),
            Err(ConfigError::UnknownFormat(_))
        ));
        assert!(matches!(
            Config::default().save(path),
            Err(ConfigError::UnknownFormat(_))
        ));
    }

    #[test]
    fn loading_a_missing_file_is_an_io_error() {
        let error = Config::load(Path::new("/nonexistent/rightmand/config.toml")).unwrap_err();
        assert!(matches!(error, ConfigError::Io(_)));
        assert!(std::error::Error::source(&error).is_some());
    }

    #[test]
    fn default_config_is_empty_and_round_trips() {
        let config = Config::default();
        assert!(config.palette.entries.is_empty());
        assert!(config.palette.issues().is_empty());
        assert_eq!(config.build_index().level_count(), 1);
        let text = config.to_text(ConfigFormat::Toml).unwrap();
        let reparsed = Config::parse(ParseRequest {
            text: &text,
            format: ConfigFormat::Toml,
        })
        .unwrap();
        assert_same((&config, &reparsed));
    }

    #[test]
    fn default_path_is_under_application_support() {
        assert_eq!(
            default_config_path(Path::new("/Users/me")),
            Path::new("/Users/me/Library/Application Support/RightMand/config.toml")
        );
    }

    #[test]
    fn enabled_true_is_omitted_from_output() {
        let config = Config {
            palette: Palette {
                entries: vec![entry((
                    'g',
                    "GitHub",
                    Target::Url(UrlTarget {
                        url: "https://github.com".to_owned(),
                    }),
                ))],
            },
            ..Config::default()
        };
        let text = config.to_text(ConfigFormat::Toml).unwrap();
        assert!(!text.contains("enabled"), "{text}");
        assert!(
            !text
                .lines()
                .any(|line| line.trim_start().starts_with("id ")),
            "ids must never be written:\n{text}"
        );
    }
}
