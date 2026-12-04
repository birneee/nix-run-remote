//! `--sudo-store`: `sudo` runs its command with the own store at `/nix/store`, as the user namespace has it

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail, ensure};
use nix::mount::{MsFlags, mount};
use nix::sched::{CloneFlags, unshare};
use nix::unistd::{chroot, geteuid};

use crate::is_executable_file;

/// environment variable with the root of the own store, set to have `sudo` enter it
pub const STORE_ROOT: &str = "NRR_HOST_SETUID_SUDO_STORE";

const STORE: &str = "/nix/store";

/// short name, long name, whether a value follows
type SudoOption = (Option<char>, &'static str, bool);

/// sudo's options (sudo(8), 1.9)
const OPTIONS: &[SudoOption] = &[
    (Some('A'), "askpass", false),
    (Some('B'), "bell", false),
    (Some('b'), "background", false),
    (Some('C'), "close-from", true),
    (Some('D'), "chdir", true),
    (Some('E'), "preserve-env", false),
    (Some('e'), "edit", false),
    (Some('g'), "group", true),
    (Some('H'), "set-home", false),
    (Some('h'), "host", true),
    (None, "help", false),
    (Some('i'), "login", false),
    (Some('K'), "remove-timestamp", false),
    (Some('k'), "reset-timestamp", false),
    (Some('l'), "list", false),
    (Some('N'), "no-update", false),
    (Some('n'), "non-interactive", false),
    (Some('P'), "preserve-groups", false),
    (Some('p'), "prompt", true),
    (Some('R'), "chroot", true),
    (Some('r'), "role", true),
    (Some('S'), "stdin", false),
    (Some('s'), "shell", false),
    (Some('T'), "command-timeout", true),
    (Some('t'), "type", true),
    (Some('U'), "other-user", true),
    (Some('u'), "user", true),
    (Some('V'), "version", false),
    (Some('v'), "validate", false),
];
/// modes that run no command of the user
const WITHOUT_COMMAND: &[&str] = &[
    "edit",
    "help",
    "list",
    "remove-timestamp",
    "validate",
    "version",
];
/// modes that run the user's shell if there is no command
const SHELL: &[&str] = &["login", "shell"];
/// root's directory to chroot into, reused; `/run` is not kept over a reboot
const ROOT_WITH_STORE: &str = "/run/nrr-host-setuid";

/// `arguments` of a forwarded `program`, changed if it is `sudo` with a command: `helper` then enters the
/// store as root and runs the command, which sudo's `PATH` would not find, by its path.
/// Fails for a sudo that would run something without the store
pub fn with_store_entry(
    program: &Path,
    helper: &OsStr,
    arguments: Vec<OsString>,
) -> Result<Vec<OsString>> {
    let Some(store_root) = env::var_os(STORE_ROOT) else {
        return Ok(arguments);
    };
    // as `sudoedit`, a name of the same program on many hosts, sudo edits files and runs no command
    let name = arguments.first().map(Path::new).and_then(Path::file_name);
    if program.file_name() != Some(OsStr::new("sudo")) || name == Some(OsStr::new("sudoedit")) {
        return Ok(arguments);
    }
    let Some(command) = command_index(&arguments).context("--sudo-store")? else {
        return Ok(arguments);
    };
    let path = env::var_os("PATH").unwrap_or_default();
    let resolved = resolve(&arguments[command], &path);
    let mut entering = arguments[..command].to_vec();
    entering.extend([helper.to_owned(), "enter".into(), store_root, resolved]);
    entering.extend_from_slice(&arguments[command + 1..]);
    Ok(entering)
}

/// Index of the command in sudo's `arguments`, which start with its name; none if sudo runs no command.
/// Fails if the command would not run as root, who alone can mount the store, and for unknown options
fn command_index(arguments: &[OsString]) -> Result<Option<usize>> {
    let mut options: Vec<(&str, Option<&str>)> = Vec::new();
    let mut index = 1;
    while let Some(argument) = arguments.get(index) {
        let argument = argument
            .to_str()
            .context("an argument of sudo is not UTF-8")?;
        let next = || arguments.get(index + 1).and_then(|value| value.to_str());
        if argument == "--" {
            index += 1;
            break;
        } else if let Some(long) = argument.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            let (_, name, takes_value) = option(|(_, known, _)| *known == name, argument)?;
            let value_follows = takes_value && attached.is_none();
            options.push((name, if value_follows { next() } else { attached }));
            index += if value_follows { 2 } else { 1 };
        } else if let Some(flags) = argument.strip_prefix('-').filter(|flags| !flags.is_empty()) {
            // the first flag with a value takes the rest of the group as it, or else the next argument
            let mut value_follows = false;
            for (position, flag) in flags.char_indices() {
                let (_, name, takes_value) =
                    option(|(short, _, _)| *short == Some(flag), argument)?;
                if !takes_value {
                    options.push((name, None));
                    continue;
                }
                let attached = &flags[position + flag.len_utf8()..];
                value_follows = attached.is_empty();
                options.push((
                    name,
                    if value_follows {
                        next()
                    } else {
                        Some(attached)
                    },
                ));
                break;
            }
            index += if value_follows { 2 } else { 1 };
        } else if is_variable(argument) {
            index += 1;
        } else {
            break;
        }
    }
    let has = |names: &[&str]| options.iter().any(|(name, _)| names.contains(name));
    let has_command = index < arguments.len();
    if has(WITHOUT_COMMAND) || !(has_command || has(SHELL)) {
        return Ok(None);
    }
    ensure!(has_command, "sudo would start a shell without the store");
    let user = options.iter().rev().find(|(name, _)| *name == "user");
    let as_root = match user {
        Some((_, user)) => matches!(user, Some("root" | "#0")),
        // with a group alone, sudo keeps the current user
        None => !has(&["group"]),
    };
    ensure!(
        as_root,
        "only root can mount the store, not the user or group given to sudo"
    );
    Ok(Some(index))
}

fn option(is_it: impl Fn(&SudoOption) -> bool, argument: &str) -> Result<SudoOption> {
    match OPTIONS.iter().find(|known| is_it(known)) {
        Some(known) => Ok(*known),
        None => bail!("unknown sudo option in {argument:?}"),
    }
}

/// `NAME=value` before the command, by sudo's rule (`is_envar` in sudo/src/parse_args.c)
fn is_variable(argument: &str) -> bool {
    argument.contains('=') && !argument.starts_with('/')
}

fn resolve(command: &OsStr, path: &OsStr) -> OsString {
    if command.as_bytes().contains(&b'/') {
        return command.to_owned();
    }
    env::split_paths(path)
        .map(|directory| directory.join(command))
        .find(|candidate| {
            fs::metadata(candidate).is_ok_and(|metadata| is_executable_file(&metadata))
        })
        .map_or(command.to_owned(), PathBuf::into_os_string)
}

/// Run by sudo: mounts the own store at `/nix/store` in a mount namespace as `nix shell` does (`chrootHelper`
/// in nix/src/nix/run.cc), but without a user namespace, then runs `command`
pub fn enter(store_root: &OsStr, command: &[OsString]) -> Result<ExitCode> {
    ensure!(
        geteuid().is_root(),
        "--sudo-store: sudo did not run its command as root, who alone can mount the store"
    );
    let own_store: OsString = [store_root, OsStr::new(STORE)].into_iter().collect();
    let no_data = None::<&str>;
    unshare(CloneFlags::CLONE_NEWNS).context("creating a mount namespace")?;
    mount(
        None::<&str>,
        "/",
        None::<&str>,
        MsFlags::MS_REC | MsFlags::MS_PRIVATE,
        no_data,
    )?;
    if Path::new(STORE).exists() {
        let mut layers = OsString::from(format!("lowerdir={STORE}:"));
        layers.push(&own_store);
        mount(
            Some("overlay"),
            STORE,
            Some("overlay"),
            MsFlags::empty(),
            Some(layers.as_os_str()),
        )
        .context("mounting the store")?;
    } else {
        let directory = env::current_dir()?;
        chroot(&root_with_store(&own_store)?)?;
        env::set_current_dir(directory)?;
    }
    let error = Command::new(&command[0]).args(&command[1..]).exec();
    Err(error).with_context(|| format!("running {:?}", command[0]))
}

/// A directory with the store and all of `/`, to chroot into: there is no `/nix` to mount on
fn root_with_store(own_store: &OsStr) -> Result<PathBuf> {
    let root = PathBuf::from(ROOT_WITH_STORE);
    let store = root.join(STORE.trim_start_matches('/'));
    fs::create_dir_all(&store)?;
    let bind = |source: &OsStr, target: &Path| {
        mount(
            Some(source),
            target,
            None::<&str>,
            MsFlags::MS_BIND | MsFlags::MS_REC,
            None::<&str>,
        )
        .with_context(|| format!("mounting {source:?}"))
    };
    bind(own_store, &store)?;
    for entry in fs::read_dir("/")? {
        let entry = entry?;
        let target = root.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() && entry.file_name() != "nix" {
            fs::create_dir_all(&target)?;
            bind(entry.path().as_os_str(), &target)?;
        } else if file_type.is_symlink() && !target.is_symlink() {
            symlink(fs::read_link(entry.path())?, &target)?;
        }
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(arguments: &[&str]) -> Result<Option<usize>> {
        let arguments: Vec<_> = arguments.iter().map(OsString::from).collect();
        command_index(&arguments)
    }

    #[test]
    fn finds_sudos_command() {
        for (arguments, command) in [
            (&["sudo", "id", "-u"][..], 1),
            (&["sudo", "-n", "-u", "root", "id"], 4),
            (&["sudo", "--user=root", "-E", "A=b", "id"], 4),
            (&["sudo", "--user", "#0", "-g", "wheel", "id"], 5),
            (&["sudo", "--preserve-env=A,B", "id"], 2),
            (&["sudo", "--", "-odd"], 2),
            (&["sudo", "a.b=1", "/bin/a=b"], 2),
            (&["sudo", "-nu", "root", "id"], 3),
            (&["sudo", "-nuroot", "id"], 2),
            (&["sudo", "-k", "id"], 2),
            (&["sudo", "-i", "id"], 2),
        ] {
            assert_eq!(index(arguments).unwrap(), Some(command), "{arguments:?}");
        }
    }

    #[test]
    fn leaves_a_sudo_without_command_alone() {
        for arguments in [
            &["sudo"][..],
            &["sudo", "-v"],
            &["sudo", "-k"],
            &["sudo", "-nl", "id"],
            &["sudo", "-u", "postgres", "-l"],
            &["sudo", "--help"],
            &["sudo", "-h"],
            &["sudo", "-e", "/etc/hosts"],
            &["sudo", "-u", "root"],
            &["sudo", "-u"],
        ] {
            assert_eq!(index(arguments).unwrap(), None, "{arguments:?}");
        }
    }

    #[test]
    fn refuses_what_would_run_without_the_store() {
        for arguments in [
            &["sudo", "-i"][..],
            &["sudo", "-s"],
            &["sudo", "-u", "postgres", "id"],
            &["sudo", "-nupostgres", "id"],
            &["sudo", "--user=postgres", "id"],
            &["sudo", "-g", "wheel", "id"],
            &["sudo", "-u", "root", "-u", "postgres", "id"],
            &["sudo", "a.b=1", "-u", "postgres", "id"],
            &["sudo", "-x", "id"],
            &["sudo", "--unknown", "id"],
        ] {
            assert!(index(arguments).is_err(), "{arguments:?}");
        }
    }

    #[test]
    fn resolves_commands_in_the_path() {
        let directory = env::current_exe().unwrap();
        let (directory, name) = (directory.parent().unwrap(), directory.file_name().unwrap());
        let path = env::join_paths([Path::new("/nonexistent"), directory]).unwrap();
        assert_eq!(resolve(name, &path), directory.join(name).into_os_string());
        assert_eq!(resolve(OsStr::new("./tool"), &path), "./tool");
        assert_eq!(resolve(OsStr::new("no such tool"), &path), "no such tool");
    }
}
