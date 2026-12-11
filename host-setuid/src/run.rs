//! `run <root>... -- <command>...`: stops the command when the ssh connection is lost, then removes the GC
//! roots that kept it until it ran

use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal};
use std::os::fd::AsFd;
use std::process::{Command, ExitCode};
use std::thread;

use anyhow::{Context, Result, ensure};
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::Signal;

use crate::running::Running;
use crate::{exit_code, leave_to_the_command};

/// Runs the command and exits with its status
pub fn run(roots: &[OsString], command: &[OsString]) -> Result<ExitCode> {
    // a terminal's signals reach the command; we wait for it to remove the roots
    leave_to_the_command(&[Signal::SIGINT, Signal::SIGQUIT, Signal::SIGHUP])?;
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .spawn()
        .with_context(|| format!("running {:?}", command[0]))?;
    let program = Running::new(&child)?;
    // with a terminal, the kernel hangs up the program itself
    if !io::stdout().is_terminal() {
        thread::spawn(move || match wait_for_lost_connection() {
            Ok(()) => program.signal(Signal::SIGHUP),
            Err(error) => eprintln!("nrr-host-setuid: not noticing a lost connection: {error:#}"),
        });
    }
    let status = child.wait()?;
    for root in roots {
        let _ = fs::remove_file(root);
    }
    Ok(ExitCode::from(exit_code(status)))
}

/// Without a terminal, sshd only closes the pipe of our stdout on a lost connection, which `poll` reports as
/// an error
fn wait_for_lost_connection() -> Result<()> {
    let stdout = io::stdout();
    let mut output = [PollFd::new(stdout.as_fd(), PollFlags::empty())];
    loop {
        match poll(&mut output, PollTimeout::NONE) {
            Err(Errno::EINTR) => continue,
            result => result?,
        };
        let events = output[0].revents().unwrap_or(PollFlags::empty());
        ensure!(!events.contains(PollFlags::POLLNVAL), "stdout is closed");
        if !events.is_empty() {
            return Ok(());
        }
    }
}
