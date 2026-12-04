use std::collections::BTreeSet;
use std::env;
use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, ensure};
use nix::mount::{MsFlags, mount};
use nix::sched::{CloneFlags, unshare};
use nix::unistd::{getgid, getuid};

use crate::{HELPER, is_executable_file, sudo};

/// searched besides `PATH`
const SYSTEM_DIRECTORIES: &[&str] = &[
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
    "/run/wrappers/bin",
];

/// Mounts this executable over the setuid, setgid and file-capability programs, then runs `command`;
/// after `--sudo-store <store root>`, the forwarder has sudo enter that store.
/// In an own user namespace, around `nix shell`: its namespace leaves no capabilities to mount, and in its
/// chroot no user namespace can be created
pub fn setup(helper: &Path, command: &[OsString]) -> Result<ExitCode> {
    let (sudo_store, command) = match command {
        [option, store_root, command @ ..] if option == "--sudo-store" => {
            (Some(store_root), command)
        }
        _ => (None, command),
    };
    ensure!(!command.is_empty(), "no command to run");
    let (user, group) = (getuid(), getgid());
    unshare(CloneFlags::CLONE_NEWUSER | CloneFlags::CLONE_NEWNS)
        .context("creating a user namespace")?;
    fs::write("/proc/self/setgroups", "deny")?;
    fs::write("/proc/self/uid_map", format!("{user} {user} 1"))?;
    fs::write("/proc/self/gid_map", format!("{group} {group} 1"))?;
    for program in privileged_programs() {
        if let Err(error) = mount(
            Some(helper),
            &program,
            None::<&str>,
            MsFlags::MS_BIND,
            None::<&str>,
        ) {
            eprintln!("nrr-host-setuid: cannot forward {program:?}: {error}");
        }
    }
    let error = Command::new(&command[0])
        .args(&command[1..])
        .env(HELPER, helper)
        .envs(sudo_store.map(|store_root| (sudo::STORE_ROOT, store_root)))
        .exec();
    Err(error).with_context(|| format!("running {:?}", command[0]))
}

// TODO programs that start the user's commands (`screen`) or need more than stdin, stdout and stderr
// (`fusermount`) break when forwarded
/// Those in `PATH` and the system directories, by their real paths: several names can lead to one program
/// (busybox's `bbsuid`)
fn privileged_programs() -> BTreeSet<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .chain(SYSTEM_DIRECTORIES.iter().map(PathBuf::from))
        .filter_map(|directory| fs::read_dir(directory).ok())
        .flatten()
        .filter_map(|entry| entry.ok()?.path().canonicalize().ok())
        .filter(|program| is_privileged(program))
        .collect()
}

fn is_privileged(program: &Path) -> bool {
    const SETUID_OR_SETGID: u32 = 0o6000;
    fs::metadata(program).is_ok_and(|metadata| {
        is_executable_file(&metadata)
            && (metadata.mode() & SETUID_OR_SETGID != 0 || has_file_capabilities(program))
    })
}

fn has_file_capabilities(program: &Path) -> bool {
    let Ok(program) = CString::new(program.as_os_str().as_bytes()) else {
        return false;
    };
    let size = unsafe {
        libc::getxattr(
            program.as_ptr(),
            c"security.capability".as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    size > 0
}
