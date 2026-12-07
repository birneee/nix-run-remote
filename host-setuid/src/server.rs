use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, IoSliceMut, Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{self, Child, Command, ExitCode};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, Result, anyhow, ensure};
use nix::cmsg_space;
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};
use nix::sys::signalfd::SignalFd;
use nix::sys::socket::sockopt::PeerCredentials;
use nix::sys::socket::{ControlMessageOwned, MsgFlags, getsockopt, recvmsg};
use nix::unistd::{Pid, getpgid, getsid, getuid, mkdtemp};

use crate::request::Request;
use crate::running::{self, Running};
use crate::{SOCKET, exit_code, stopping_signals};

struct Server {
    /// the store URL nrr uses
    store: OsString,
    /// the forwarded programs
    running: Mutex<Vec<Arc<Running>>>,
}

/// Runs `command` and exits with its status; meanwhile runs the programs its forwarders ask for
pub fn serve(store: &OsStr, command: &[OsString]) -> Result<ExitCode> {
    // blocked before any thread starts, so that only `stop_on` takes them
    let stopping = stopping_signals();
    stopping.thread_block()?;
    // mode 700: the socket is ours alone
    let directory = mkdtemp(&env::temp_dir().join("nrr-host-setuid.XXXXXX"))?;
    let socket = directory.join("socket");
    let listener = UnixListener::bind(&socket)?;
    let server = Arc::new(Server {
        store: store.to_owned(),
        running: Mutex::default(),
    });
    thread::spawn({
        let server = server.clone();
        let directory = directory.clone();
        move || server.stop_on(stopping, &directory)
    });
    thread::spawn({
        let server = server.clone();
        move || server.accept(listener)
    });
    leave_terminal_signals_to_the_command()?;
    let status = with_stopping_signals(Command::new(&command[0]))
        .args(&command[1..])
        .env(SOCKET, &socket)
        .status();
    // still running, they would keep the ssh connection open
    running::stop(&server.running.lock().unwrap().clone());
    let _ = fs::remove_dir_all(&directory);
    let status = status.with_context(|| format!("running {:?}", command[0]))?;
    Ok(ExitCode::from(exit_code(status)))
}

/// unblocks the stopping signals in the program: a blocked signal mask is inherited
fn with_stopping_signals(mut command: Command) -> Command {
    // pthread_sigmask is async-signal-safe
    unsafe {
        command.pre_exec(|| stopping_signals().thread_unblock().map_err(io::Error::from));
    }
    command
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

impl Server {
    fn accept(self: Arc<Self>, listener: UnixListener) {
        for forwarder in listener.incoming() {
            let Ok(forwarder) = forwarder else { continue };
            let server = self.clone();
            thread::spawn(move || {
                if let Err(error) = server.run_forwarded(forwarder) {
                    eprintln!("nrr-host-setuid: {error:#}");
                }
            });
        }
    }

    /// On one of the `signals`, or a lost ssh connection: stops the forwarded programs, removes the socket
    /// and exits; the command keeps running, as without us
    fn stop_on(&self, signals: SigSet, directory: &Path) -> ! {
        let signal = wait_for_stop(signals).unwrap_or_else(|error| {
            eprintln!("nrr-host-setuid: not noticing a lost connection: {error:#}");
            signals.wait().unwrap_or(Signal::SIGTERM)
        });
        let running = self.running.lock().unwrap().clone();
        running::stop(&running);
        let _ = fs::remove_dir_all(directory);
        process::exit(128 + signal as i32)
    }

    fn run_forwarded(&self, mut forwarder: UnixStream) -> Result<()> {
        let peer = getsockopt(&forwarder, PeerCredentials)?;
        ensure!(
            peer.uid() == getuid().as_raw(),
            "rejected a connection of user {}",
            peer.uid()
        );
        let (mut request, [stdin, stdout, stderr]) = receive(&mut forwarder)?;
        // outside of the namespace, Nix's variable tells programs like ephx where the store is; inside, `nix`
        // would try to enter it again
        request.set_default("NIX_REMOTE", self.store.clone());
        let mut command = with_stopping_signals(request.command());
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
        let mut child = match command.spawn() {
            Ok(child) => child,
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
        let program = match Running::new(&child) {
            Ok(program) => Arc::new(program),
            Err(error) => {
                let _ = child.kill();
                return Err(error).context("watching the program");
            }
        };
        self.running.lock().unwrap().push(program.clone());
        let status = watch(&mut forwarder, &program, &mut child);
        self.running
            .lock()
            .unwrap()
            .retain(|other| !Arc::ptr_eq(other, &program));
        // the forwarder may be gone
        let _ = forwarder.write_all(&[status]);
        Ok(())
    }
}

/// Waits for one of the blocked `signals`, or a lost ssh connection, which counts as `SIGHUP`. With a
/// terminal, sshd sends `SIGHUP`; without, it only closes the pipe of our stdout, which `poll` then reports
/// as an error. A file never does.
fn wait_for_stop(signals: SigSet) -> Result<Signal> {
    let signal_fd = SignalFd::new(&signals)?;
    let stdout = io::stdout();
    let mut ready = [
        PollFd::new(signal_fd.as_fd(), PollFlags::POLLIN),
        PollFd::new(stdout.as_fd(), PollFlags::empty()),
    ];
    loop {
        match poll(&mut ready, PollTimeout::NONE) {
            Err(Errno::EINTR) => continue,
            result => result?,
        };
        let [signal, output] = ready
            .each_ref()
            .map(|fd| fd.revents().unwrap_or(PollFlags::empty()));
        if signal.contains(PollFlags::POLLIN)
            && let Some(info) = signal_fd.read_signal()?
        {
            return Ok(Signal::try_from(info.ssi_signo as i32)?);
        }
        ensure!(!output.contains(PollFlags::POLLNVAL), "stdout is closed");
        if output.intersects(PollFlags::POLLERR | PollFlags::POLLHUP) {
            return Ok(Signal::SIGHUP);
        }
    }
}

/// Waits for the program and returns its exit code; relays the signals the forwarder sends, and stops the
/// program when the forwarder goes away
fn watch(forwarder: &mut UnixStream, program: &Arc<Running>, child: &mut Child) -> u8 {
    loop {
        let mut ready = [
            PollFd::new(program.as_fd(), PollFlags::POLLIN),
            PollFd::new(forwarder.as_fd(), PollFlags::POLLIN),
        ];
        match poll(&mut ready, PollTimeout::NONE) {
            Err(Errno::EINTR) => continue,
            Err(_) => break,
            Ok(_) => {}
        }
        let [exited, from_forwarder] =
            ready.map(|fd| fd.revents().is_some_and(|events| !events.is_empty()));
        if exited {
            break;
        }
        if !from_forwarder {
            continue;
        }
        let mut signal = [0];
        match forwarder.read(&mut signal) {
            Ok(1) => {
                if let Ok(signal) = Signal::try_from(i32::from(signal[0])) {
                    program.signal(signal);
                }
            }
            _ => {
                running::stop(std::slice::from_ref(program));
                break;
            }
        }
    }
    child.wait().map_or(255, exit_code)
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
