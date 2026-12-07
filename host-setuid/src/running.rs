use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::process::Child;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

/// longer than ephx needs to roll back after `SIGTERM` (`stop_timeout`, 10 s)
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// A program started for a forwarder, held by a pidfd: a reused pid is never signalled
pub struct Running {
    pidfd: OwnedFd,
    pid: Pid,
}

impl Running {
    pub fn new(child: &Child) -> io::Result<Self> {
        // the child is not reaped yet, so its pid is still its own
        let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id(), 0) };
        if pidfd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Running {
            pidfd: unsafe { OwnedFd::from_raw_fd(pidfd as RawFd) },
            pid: Pid::from_raw(child.id() as i32),
        })
    }

    /// Signals the program and the processes it started. A setuid program that sets all its uids, like
    /// ephx, can't be signalled by us; its child of our user can, and its end ends the program.
    pub fn signal(&self, signal: Signal) {
        // only while it runs: then its pid, and so the parent of its children, is still its own
        if self.has_exited_within(Duration::ZERO) {
            return;
        }
        let descendants = descendants(self.pid);
        let _ = self.signal_program(signal);
        for process in descendants {
            let _ = kill(process, signal);
        }
    }

    fn signal_program(&self, signal: Signal) -> io::Result<()> {
        let result = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.pidfd.as_raw_fd(),
                signal as libc::c_int,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn has_exited_within(&self, timeout: Duration) -> bool {
        let timeout = PollTimeout::try_from(timeout).unwrap_or(PollTimeout::MAX);
        let mut pidfd = [PollFd::new(self.as_fd(), PollFlags::POLLIN)];
        poll(&mut pidfd, timeout).is_ok_and(|ready| ready > 0)
    }
}

impl AsFd for Running {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.pidfd.as_fd()
    }
}

/// `SIGTERM`, then `SIGKILL` for those still running after `STOP_TIMEOUT`
pub fn stop(programs: &[Arc<Running>]) {
    for program in programs {
        program.signal(Signal::SIGTERM);
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    for program in programs {
        if !program.has_exited_within(deadline.saturating_duration_since(Instant::now())) {
            program.signal(Signal::SIGKILL);
        }
    }
}

/// The children of `root`, theirs and so on, by the parents in /proc
fn descendants(root: Pid) -> Vec<Pid> {
    let mut children = HashMap::<Pid, Vec<Pid>>::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        if let Some(parent) = parent(pid) {
            children.entry(parent).or_default().push(Pid::from_raw(pid));
        }
    }
    let mut found = Vec::new();
    let mut pending = vec![root];
    while let Some(process) = pending.pop() {
        let processes = children.remove(&process).unwrap_or_default();
        found.extend(&processes);
        pending.extend(processes);
    }
    found
}

/// from /proc/<pid>/stat: "<pid> (<name>) <state> <parent> …", where the name may contain anything
fn parent(pid: i32) -> Option<Pid> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, fields) = stat.rsplit_once(')')?;
    let parent = fields.split_whitespace().nth(1)?.parse().ok()?;
    Some(Pid::from_raw(parent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn finds_grandchildren() {
        let mut shell = Command::new("sh")
            .args(["-c", "sleep 30 & echo $!; wait"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        io::BufRead::read_line(
            &mut io::BufReader::new(shell.stdout.take().unwrap()),
            &mut line,
        )
        .unwrap();
        let sleep = Pid::from_raw(line.trim().parse().unwrap());
        let found = descendants(Pid::from_raw(shell.id() as i32));
        let _ = kill(sleep, Signal::SIGKILL);
        shell.wait().unwrap();
        assert_eq!(found, [sleep]);
    }
}
