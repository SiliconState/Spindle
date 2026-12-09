//! `spindle init`: what a new install is told and, when asked, given. It says whether
//! commands can be sandboxed on this machine (and what to install where they cannot),
//! whether a run's memory is bounded, which providers are ready and how to add one, and
//! what to run next. `--service` also writes a systemd user unit that runs `serve` for
//! the host directory; the commands that start it are printed, not run. Nothing else on
//! the machine is changed, and nothing is sent anywhere.
use spindle_store::agent;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

const USAGE: &str = "usage: spindle [--dir HOST] init [--service [SERVE OPTIONS]] [--force]";

/// What `init` was asked for: the unit too (`service`: the options its `serve` takes),
/// and whether one that exists may be replaced.
pub struct Asked {
    service: Option<Vec<String>>,
    force: bool,
}

/// `args`: `--force` anywhere, and `--service` followed by the options `serve` takes.
/// Anything else is not `init`'s (the error is its usage).
pub fn asked(args: Vec<String>) -> Result<Asked> {
    let force = args.iter().any(|arg| arg == "--force");
    let args: Vec<String> = args.into_iter().filter(|arg| arg != "--force").collect();
    let service = match args.split_first() {
        None => None,
        Some((first, options)) if first == "--service" => Some(options.to_vec()),
        Some(_) => return Err(USAGE.into()),
    };
    Ok(Asked { service, force })
}

/// `check`: whether `serve` takes the options a unit would give it, as it says itself.
pub fn run(
    dir: PathBuf,
    Asked { service, force }: Asked,
    version: &str,
    check: impl Fn(&[String]) -> Result<()>,
) -> Result<()> {
    println!("{version}");
    let sandbox = agent::sandbox_state();
    match &sandbox {
        Ok(()) => line("ok", "sandbox", "commands run in a bubblewrap sandbox"),
        Err(why) => line(
            "warn",
            "sandbox",
            &format!(
                "{why}: commands would run directly on this machine. Install bubblewrap \
                 (Debian, Ubuntu: `sudo apt install bubblewrap`; Fedora: `sudo dnf install \
                 bubblewrap`; Arch: `sudo pacman -S bubblewrap`); where it is installed and \
                 still refused, the system does not let users make namespaces"
            ),
        ),
    }
    // (As a run finds it: said to be delegated, and one this process can make children in.)
    match agent::runs_bounded() {
        true => line(
            "ok",
            "memory",
            "runs have a cgroup of their own (delegated)",
        ),
        false => line(
            "warn",
            "memory",
            "no delegated cgroup here, so a run's memory is not reliably bounded; the \
             unit `spindle init --service` writes gives `serve` one",
        ),
    }
    let providers = agent::providers().unwrap_or_default();
    let ready: Vec<&str> = providers
        .iter()
        .filter(|(_, state)| state.is_ok())
        .map(|(id, _)| id.as_str())
        .collect();
    match ready.is_empty() {
        false => line(
            "ok",
            "providers",
            &format!("{} ready: {}", ready.len(), ready.join(", ")),
        ),
        true => line(
            "warn",
            "providers",
            "none ready: sign in (`spindle login chatgpt`), or save a key (`spindle login \
             PROVIDER KEY`); `spindle providers` lists them",
        ),
    }
    match &service {
        None => {
            let host = shell_word(&dir.display().to_string());
            println!();
            println!("Next:");
            println!("  A thread in the terminal (DIR: any new folder):");
            println!("    spindle --dir DIR new \"say hello\"");
            println!("  The phone UI, on http://127.0.0.1:8790:");
            println!("    spindle --dir {host} serve");
            println!("  A systemd unit that keeps it running:");
            println!("    spindle --dir {host} init --service");
            Ok(())
        }
        Some(options) => {
            check(options)?;
            let unit = unit_path()?;
            if unit.exists() && !force {
                return Err(format!("{} exists: `--force` replaces it", unit.display()));
            }
            let exe = std::env::current_exe()
                .and_then(|exe| exe.canonicalize())
                .map_err(|error| format!("cannot tell where this spindle is: {error}"))?;
            let host = std::path::absolute(&dir).map_err(|error| error.to_string())?;
            let text = unit_text(&exe, &host, &placed(options)?);
            let parent = unit.parent().ok_or("the unit has no directory")?;
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            spindle_store::durable::write(&unit, text.as_bytes())
                .map_err(|error| format!("cannot write {}: {error}", unit.display()))?;
            println!();
            println!(
                "Wrote {}. To start it now and at every login:",
                unit.display()
            );
            println!("  systemctl --user daemon-reload");
            println!("  systemctl --user enable --now spindle");
            println!("To keep it running while you are logged out:");
            println!("  loginctl enable-linger \"$USER\"");
            println!("Its log: journalctl --user -u spindle -f");
            println!(
                "Its pairing key, for the first screen: {}/pairing.key",
                host.display()
            );
            Ok(())
        }
    }
}

fn line(state: &str, check: &str, detail: &str) {
    println!("{state:<4} {check:<10} {detail}");
}

/// `serve`'s options as a unit takes them: a directory named from here (`--dev-source`)
/// by its whole path, since a unit's `serve` starts in the home directory, not in this
/// one.
fn placed(options: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(options.len());
    let mut directory = false;
    for option in options {
        out.push(match directory {
            true => std::path::absolute(option)
                .map_err(|error| format!("{option}: {error}"))?
                .display()
                .to_string(),
            false => option.clone(),
        });
        directory = option == "--dev-source";
    }
    Ok(out)
}

/// Where a user's own units go.
fn unit_path() -> Result<PathBuf> {
    let config = match std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(
            std::env::var_os("HOME").ok_or("HOME is not set: cannot tell where units go")?,
        )
        .join(".config"),
    };
    Ok(config.join("systemd/user/spindle.service"))
}

/// The unit: `serve` for `host` by the binary at `exe`, started again if it fails, with a
/// cgroup of its own delegated to it (so that every run gets one: its memory and task
/// count bounded, and all of it ended at once).
fn unit_text(exe: &Path, host: &Path, options: &[String]) -> String {
    let mut command = vec![
        exe.display().to_string(),
        "--dir".into(),
        host.display().to_string(),
        "serve".into(),
    ];
    command.extend(options.iter().cloned());
    let command: Vec<String> = command.iter().map(|word| unit_word(word)).collect();
    format!(
        "# Written by `spindle init --service`; `--force` writes it again.\n\
         [Unit]\n\
         Description=Spindle host ({})\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         ExecStart={}\n\
         Restart=on-failure\n\
         RestartSec=2\n\
         Delegate=yes\n\
         Environment=DEXT_CGROUP_DELEGATED=1\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        host.display()
            .to_string()
            .replace('%', "%%")
            .replace('\n', " "),
        command.join(" ")
    )
}

/// A word as a shell takes it back whole: as it is where it is plain, else in single
/// quotes.
fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_@:./=+,-".contains(&b));
    match plain {
        true => word.to_string(),
        false => format!("'{}'", word.replace('\'', "'\\''")),
    }
}

/// One word of a unit's command line as systemd reads it back: `%` and `$` doubled
/// (specifiers and variables otherwise), and quoted, with `"` and `\` escaped, where it
/// holds anything but plain characters.
fn unit_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_@:./=+,-".contains(&b));
    if plain {
        return word.to_string();
    }
    let mut out = String::from("\"");
    for c in word.chars() {
        match c {
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unit_runs_serve_for_its_host_with_a_cgroup_of_its_own() {
        let text = unit_text(
            Path::new("/home/me/.local/bin/spindle"),
            Path::new("/home/me/my host"),
            &[
                "--port".into(),
                "9000".into(),
                "--origin".into(),
                "https://h.example".into(),
            ],
        );
        assert!(
            text.contains(
                "ExecStart=/home/me/.local/bin/spindle --dir \"/home/me/my host\" serve --port 9000 --origin https://h.example\n"
            ),
            "{text}"
        );
        for line in [
            "Restart=on-failure",
            "Delegate=yes",
            "Environment=DEXT_CGROUP_DELEGATED=1",
            "WantedBy=default.target",
        ] {
            assert!(text.lines().any(|l| l == line), "{line}: {text}");
        }
        // What systemd would read as its own (a specifier, a variable, a quote) is the
        // word's own characters again once it has read it.
        assert_eq!(unit_word("a%b"), "\"a%%b\"");
        assert_eq!(unit_word("$HOME/x"), "\"$$HOME/x\"");
        assert_eq!(
            unit_word("say \"hi\" \\ there"),
            "\"say \\\"hi\\\" \\\\ there\""
        );
        assert_eq!(unit_word(""), "\"\"");
        assert_eq!(unit_word("plain-word_1.2:/x=y"), "plain-word_1.2:/x=y");
        assert_eq!(shell_word("/home/me/host"), "/home/me/host");
        // A directory named from here is written by its whole path.
        let here = std::env::current_dir().unwrap();
        assert_eq!(
            placed(&[
                "--port".into(),
                "9000".into(),
                "--dev-source".into(),
                "src".into()
            ])
            .unwrap(),
            [
                "--port",
                "9000",
                "--dev-source",
                &here.join("src").display().to_string()
            ]
        );
        // One that is whole already stays as written (where units are written: on
        // Windows a path with no drive is not whole, and is given this one's).
        if cfg!(unix) {
            assert_eq!(
                placed(&["--dev-source".into(), "/opt/spindle".into()]).unwrap(),
                ["--dev-source", "/opt/spindle"]
            );
        }
        assert_eq!(shell_word("/home/me/my host's"), "'/home/me/my host'\\''s'");
    }
}
