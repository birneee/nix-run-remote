use std::io::{self, IsTerminal};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use anyhow::{Result, bail};
use log::debug;
use nix::sys::prctl::set_pdeathsig;
use nix::sys::signal::Signal;
use tempfile::TempDir;

use crate::nix::{LAYOUT_PROBE, Layout, Shell, quote};

/// ssh connection multiplexed over one control master (as nixos-rebuild-ng)
pub struct Ssh {
    destination: String,
    options: Vec<String>,
    _control_dir: TempDir,
}

pub struct Host {
    pub os: String,
    pub machine: String,
    pub layout: Layout,
}

impl Ssh {
    pub fn new(host: &str) -> Result<Self> {
        let control_dir = tempfile::Builder::new().prefix("nrr").tempdir()?;
        let options = [
            "ControlMaster=auto".to_owned(),
            format!("ControlPath={}/ssh-%C", control_dir.path().display()),
            "ControlPersist=60".to_owned(),
            // fail fast on unreachable hosts instead of waiting for TCP's timeout
            "ConnectTimeout=10".to_owned(),
        ]
        .into_iter()
        .flat_map(|option| ["-o".to_owned(), option])
        .collect();
        Ok(Ssh {
            destination: format!("ssh://{host}"),
            options,
            _control_dir: control_dir,
        })
    }

    /// `ssh <options> <destination> <remote command>`, without stdin: ssh would consume ours
    pub fn command(&self, remote_command: &str) -> Command {
        let mut command = self.ssh(false, remote_command);
        command.stdin(Stdio::null());
        command
    }

    /// `command` for an interactive program: with our stdin, and a terminal if stdin is one. ssh ends with
    /// nrr, also when nrr is killed, so that the program on the host is hung up
    pub fn interactive_command(&self, remote_command: &str) -> Command {
        let mut command = self.ssh(io::stdin().is_terminal(), remote_command);
        // prctl is async-signal-safe
        unsafe {
            command.pre_exec(|| set_pdeathsig(Signal::SIGTERM).map_err(io::Error::from));
        }
        command
    }

    fn ssh(&self, terminal: bool, remote_command: &str) -> Command {
        debug!("ssh {}: {remote_command}", self.destination);
        let mut command = Command::new("ssh");
        command.args(&self.options);
        if terminal {
            command.arg("-t");
        }
        command.arg(&self.destination).arg(remote_command);
        command
    }

    pub fn run(&self, remote_command: &str) -> Result<String> {
        let output = self
            .command(remote_command)
            .stderr(Stdio::inherit())
            .output()?;
        if !output.status.success() {
            bail!(
                "'{remote_command}' failed on '{}' with {}",
                self.destination,
                output.status
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    pub fn probe(&self) -> Result<Host> {
        let output = self.run(&posix(&format!("uname -s && uname -m && {LAYOUT_PROBE}")))?;
        let [os, machine, layout @ ..] = &output.lines().collect::<Vec<_>>()[..] else {
            bail!("unexpected output of the host probe: {output:?}");
        };
        Ok(Host {
            os: os.to_string(),
            machine: machine.to_string(),
            layout: Layout::from_lines(layout)?,
        })
    }
}

/// Remote command running a one-line POSIX `script`: ssh passes commands to the login shell, which may be fish or csh
fn posix(script: &str) -> String {
    format!("sh -c {}", quote(script))
}

impl Shell for Ssh {
    fn shell(&self, script: &str) -> Command {
        self.command(&posix(script))
    }
}

impl Drop for Ssh {
    fn drop(&mut self) {
        let _ = Command::new("ssh")
            .args(&self.options)
            .args(["-O", "exit", &self.destination])
            .stderr(Stdio::null())
            .status();
    }
}
