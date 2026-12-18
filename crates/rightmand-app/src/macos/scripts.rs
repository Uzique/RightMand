//! Shell and AppleScript targets.
//!
//! Scripts never run on the main thread or the event tap thread: each one
//! gets a short-lived worker thread that spawns the child process, waits for
//! it, and reports a failure through [`notify`]. The child is detached from
//! RightMand's standard input and output.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use rightmand_core::palette::{AppleScriptTarget, ScriptSource, ShellMode, ShellTarget};

use super::bookmark;
use super::notify::{self, Notice};

/// Longest stderr excerpt shown in a failure notification.
const STDERR_EXCERPT_CHARS: usize = 300;

/// Parameters of [`run_shell`].
#[derive(Clone, Debug)]
pub struct RunShellRequest {
    /// The shortcut's name, used as the notification title.
    pub name: String,
    /// What to run.
    pub target: ShellTarget,
    /// The login shell to run it with, e.g. `/bin/zsh`.
    pub shell: String,
}

/// Parameters of [`run_applescript`].
#[derive(Clone, Debug)]
pub struct RunAppleScriptRequest {
    /// The shortcut's name, used as the notification title.
    pub name: String,
    /// What to run.
    pub target: AppleScriptTarget,
}

/// Runs a shell target through a login shell (`<shell> -lc …`), detached.
pub fn run_shell(req: RunShellRequest) {
    let RunShellRequest {
        name,
        target,
        shell,
    } = req;
    let mut command = Command::new(&shell);
    match &target.source {
        ScriptSource::Inline(script) => {
            command.arg("-lc").arg(script);
        }
        ScriptSource::File(file) => {
            let path = bookmark::locate(file).path;
            if is_executable(&path) {
                // `$0` is the script path: the file runs under its own
                // shebang, inside the login shell's environment.
                command.arg("-lc").arg("exec \"$0\"").arg(&path);
            } else {
                command.arg("-l").arg(&path);
            }
        }
    }
    command.current_dir(working_dir(target.working_dir.as_deref()));
    spawn(Job {
        name,
        command,
        report_failure: target.mode == ShellMode::NotifyOnFailure,
    });
}

/// Runs an AppleScript target through `/usr/bin/osascript`, detached.
/// Errors are always reported.
pub fn run_applescript(req: RunAppleScriptRequest) {
    let RunAppleScriptRequest { name, target } = req;
    let mut command = Command::new("/usr/bin/osascript");
    match &target.source {
        ScriptSource::Inline(script) => {
            command.arg("-e").arg(script);
        }
        ScriptSource::File(file) => {
            command.arg(bookmark::locate(file).path);
        }
    }
    command.current_dir(working_dir(None));
    spawn(Job {
        name,
        command,
        report_failure: true,
    });
}

struct Job {
    name: String,
    command: Command,
    report_failure: bool,
}

fn spawn(job: Job) {
    let name = job.name.clone();
    let spawned = thread::Builder::new()
        .name("rightmand.script".to_owned())
        .spawn(move || run(job));
    if let Err(error) = spawned {
        notify::post(Notice {
            title: name,
            body: format!("Could not start a worker thread: {error}"),
        });
    }
}

fn run(job: Job) {
    let Job {
        name,
        mut command,
        report_failure,
    } = job;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(if report_failure {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let output = match command.spawn() {
        Ok(child) => child.wait_with_output(),
        Err(error) => Err(error),
    };
    if !report_failure {
        if let Err(error) = output {
            log::warn!("{name}: could not run: {error}");
        }
        return;
    }
    match output {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let status = match output.status.code() {
                Some(code) => format!("Exited with status {code}."),
                None => "Terminated by a signal.".to_owned(),
            };
            let excerpt = excerpt(&String::from_utf8_lossy(&output.stderr));
            notify::post(Notice {
                title: name,
                body: if excerpt.is_empty() {
                    status
                } else {
                    format!("{status} {excerpt}")
                },
            });
        }
        Err(error) => notify::post(Notice {
            title: name,
            body: format!("Could not run: {error}"),
        }),
    }
}

/// The last part of a script's stderr, trimmed to notification size.
fn excerpt(stderr: &str) -> String {
    let trimmed = stderr.trim();
    let count = trimmed.chars().count();
    if count <= STDERR_EXCERPT_CHARS {
        return trimmed.to_owned();
    }
    let tail: String = trimmed.chars().skip(count - STDERR_EXCERPT_CHARS).collect();
    format!("…{tail}")
}

fn working_dir(configured: Option<&str>) -> PathBuf {
    let chosen = configured
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(bookmark::expand_tilde)
        .filter(|dir| dir.is_dir());
    chosen.unwrap_or_else(|| bookmark::expand_tilde("~"))
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_stderr_is_kept_whole() {
        assert_eq!(excerpt("  boom\n"), "boom");
        assert_eq!(excerpt(""), "");
    }

    #[test]
    fn long_stderr_keeps_its_tail() {
        let long = format!("{}END", "x".repeat(1000));
        let cut = excerpt(&long);
        assert!(cut.starts_with('…'));
        assert!(cut.ends_with("END"));
        assert_eq!(cut.chars().count(), STDERR_EXCERPT_CHARS + 1);
    }

    #[test]
    fn working_dir_falls_back_to_home() {
        let home = bookmark::expand_tilde("~");
        assert_eq!(working_dir(None), home);
        assert_eq!(working_dir(Some("   ")), home);
        assert_eq!(working_dir(Some("/definitely/not/here")), home);
        assert_eq!(working_dir(Some("/usr/bin")), PathBuf::from("/usr/bin"));
    }

    #[test]
    fn executable_bit_is_detected() {
        assert!(is_executable(Path::new("/bin/sh")));
        assert!(!is_executable(Path::new("/etc/hosts")));
        assert!(!is_executable(Path::new("/usr/bin")));
    }
}
