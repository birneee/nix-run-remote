use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{IoSliceMut, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::thread;

use anyhow::{Context, Result, anyhow, ensure};
use nix::cmsg_space;
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};
use nix::sys::socket::sockopt::PeerCredentials;
use nix::sys::socket::{ControlMessageOwned, MsgFlags, getsockopt, recvmsg};
use nix::unistd::{Pid, getpgid, getsid, getuid, mkdtemp};

use crate::request::Request;
use crate::{SOCKET, exit_code};

// TODO killed by a signal (ssh connection lost), the socket directory stays
/// Runs `command` and exits with its status; meanwhile runs the programs its forwarders ask for
pub fn serve(store: &OsStr, command: &[OsString]) -> Result<ExitCode> {
    let own_store = store.to_owned();
    // mode 700: the socket is ours alone
    let directory = mkdtemp(&env::temp_dir().join("nrr-host-setuid.XXXXXX"))?;
    let socket = directory.join("socket");
    let listener = UnixListener::bind(&socket)?;
    thread::spawn(move || {
        for forwarder in listener.incoming() {
            let Ok(forwarder) = forwarder else { continue };
            let own_store = own_store.clone();
            thread::spawn(move || {
                if let Err(error) = run_forwarded(forwarder, own_store) {
                    eprintln!("nrr-host-setuid: {error:#}");
                }
            });
        }
    });
    leave_terminal_signals_to_the_command()?;
    let status = Command::new(&command[0])
        .args(&command[1..])
        .env(SOCKET, &socket)
        .status();
    let _ = fs::remove_dir_all(&directory);
    let status = status.with_context(|| format!("running {:?}", command[0]))?;
    Ok(ExitCode::from(exit_code(status)))
}

/// Ctrl-C reaches our process group too. Handlers, not `SIG_IGN`: they are reset in the programs we start
fn leave_terminal_signals_to_the_command() -> Result<()> {
    extern "C" fn ignore(_: libc::c_int) {}
    let action = SigAction::new(
        SigHandler::Handler(ignore),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    for terminal_signal in [Signal::SIGINT, Signal::SIGQUIT] {
        unsafe { sigaction(terminal_signal, &action) }?;
    }
    Ok(())
}

fn run_forwarded(mut forwarder: UnixStream, own_store: OsString) -> Result<()> {
    let peer = getsockopt(&forwarder, PeerCredentials)?;
    ensure!(
        peer.uid() == getuid().as_raw(),
        "rejected a connection of user {}",
        peer.uid()
    );
    let (mut request, [stdin, stdout, stderr]) = receive(&mut forwarder)?;
    // outside of the namespace, Nix's variable tells programs like ephx where the store is; inside, `nix`
    // would try to enter it again
    request.set_default("NIX_REMOTE", own_store);
    let mut command = request.command();
    let mut forwarder_stderr = File::from(stderr.try_clone()?);
    command.stdin(stdin).stdout(stdout).stderr(stderr);
    if !Path::new(&request.directory).is_dir() {
        let _ = writeln!(
            forwarder_stderr,
            "nrr-host-setuid: {:?} only exists in the store, running in /",
            request.directory
        );
        command.current_dir("/");
    }
    // the forwarder's process group: in the terminal's foreground if the forwarder is
    let forwarder_process = Pid::from_raw(peer.pid());
    // sudo remembers the password per terminal: not for our user's other sessions
    ensure!(
        getsid(Some(forwarder_process))? == getsid(None)?,
        "rejected a connection from another session"
    );
    command.process_group(getpgid(Some(forwarder_process))?.as_raw());
    let mut program = match command.spawn() {
        Ok(program) => program,
        Err(error) => {
            let _ = writeln!(
                forwarder_stderr,
                "nrr-host-setuid: {:?}: {error}",
                request.program
            );
            forwarder.write_all(&[127])?;
            return Ok(());
        }
    };
    // TODO a forwarder killed meanwhile (`timeout 5 sudo …`) leaves the program running
    let status = program.wait().map_or(255, exit_code);
    forwarder.write_all(&[status])?;
    Ok(())
}

/// The forwarder's stdin, stdout and stderr come with the length of the request, then the request
fn receive(forwarder: &mut UnixStream) -> Result<(Request, [OwnedFd; 3])> {
    let mut length = [0; 8];
    let mut control = cmsg_space!([RawFd; 3]);
    let descriptors = {
        let mut buffers = [IoSliceMut::new(&mut length)];
        let message = recvmsg::<()>(
            forwarder.as_raw_fd(),
            &mut buffers,
            Some(&mut control),
            MsgFlags::MSG_CMSG_CLOEXEC,
        )?;
        ensure!(message.bytes == 8, "truncated request");
        message
            .cmsgs()?
            .flat_map(|control_message| match control_message {
                ControlMessageOwned::ScmRights(descriptors) => descriptors,
                _ => Vec::new(),
            })
            .map(|descriptor| unsafe { OwnedFd::from_raw_fd(descriptor) })
            .collect::<Vec<_>>()
    };
    let descriptors = descriptors
        .try_into()
        .map_err(|_| anyhow!("expected three file descriptors"))?;
    let mut request = vec![0; u64::from_le_bytes(length) as usize];
    forwarder.read_exact(&mut request)?;
    Ok((Request::decode(&request)?, descriptors))
}
