//! Helper of `nrr` on the host, in five roles:
//! - `run <root>... -- <command>...`: runs the command, hangs it up when the ssh connection is lost, then
//!   removes the GC roots
//!
//! For `--host-setuid`:
//! - `setup <command>...`: mounts this executable over the setuid programs in a user namespace, then runs
//!   the command, `nix shell`
//! - forwarder, started as one of those programs: has the server run the real one
//! - `serve <store> <command>...`: runs the command, the setup, and outside of its user namespace the
//!   programs its forwarders ask for, with `NIX_REMOTE` set to the store URL
//! - `enter <store root> <command>...`, run by sudo: runs the command with the own store at `/nix/store`

mod forwarder;
mod request;
mod run;
mod running;
mod server;
mod setup;
mod sudo;

use std::env;
use std::ffi::OsString;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::process::{ExitCode, ExitStatus};

use anyhow::{Result, bail};
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};

/// environment variable with the server's socket
const SOCKET: &str = "NRR_HOST_SETUID_SOCKET";
/// environment variable with the path of this executable; a forwarder runs from another one
const HELPER: &str = "NRR_HOST_SETUID";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("nrr-host-setuid: {error:#}");
            ExitCode::from(126)
        }
    }
}

fn run() -> Result<ExitCode> {
    let executable = env::current_exe()?;
    // TODO a program started without our environment (`env -i sudo`) is not recognized as forwarder
    if let Some(helper) = env::var_os(HELPER).filter(|helper| *helper != executable) {
        return forwarder::forward(executable, &helper);
    }
    let arguments: Vec<OsString> = env::args_os().skip(1).collect();
    if let Some((role, rest)) = arguments.split_first()
        && role == "run"
        && let Some(separator) = rest.iter().position(|argument| argument == "--")
        && separator + 1 < rest.len()
    {
        return run::run(&rest[..separator], &rest[separator + 1..]);
    }
    match arguments.split_first() {
        Some((role, [store, command @ ..])) if role == "serve" && !command.is_empty() => {
            server::serve(store, command)
        }
        Some((role, command)) if role == "setup" && !command.is_empty() => {
            setup::setup(&executable, command)
        }
        Some((role, [store_root, command @ ..])) if role == "enter" && !command.is_empty() => {
            sudo::enter(store_root, command)
        }
        _ => {
            bail!(
                "usage: nrr-host-setuid run <root>... --|serve <store>|setup|enter <store root> <command>..."
            )
        }
    }
}

/// end a forwarded program; the forwarder relays them, the server stops all
fn stopping_signals() -> SigSet {
    let mut signals = SigSet::empty();
    signals.add(Signal::SIGHUP);
    signals.add(Signal::SIGTERM);
    signals
}

/// as a shell reports it
fn is_executable_file(metadata: &Metadata) -> bool {
    metadata.is_file() && metadata.mode() & 0o111 != 0
}

fn exit_code(status: ExitStatus) -> u8 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or(status.signal().map(|signal| 128 + signal))
        .unwrap_or(255) as u8
}

/// Lets the `signals` reach only the command we start, e.g. a terminal's. Handlers, not `SIG_IGN`: they are
/// reset in the command
fn leave_to_the_command(signals: &[Signal]) -> Result<()> {
    extern "C" fn ignore(_: libc::c_int) {}
    let action = SigAction::new(
        SigHandler::Handler(ignore),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    for signal in signals {
        unsafe { sigaction(*signal, &action) }?;
    }
    Ok(())
}
