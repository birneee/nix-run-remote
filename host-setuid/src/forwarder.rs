use std::env;
use std::ffi::OsStr;
use std::io::{IoSlice, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;

use anyhow::{Context, Result};
use nix::sys::signal::{SigHandler, Signal, signal};
use nix::sys::socket::{ControlMessage, MsgFlags, sendmsg};

use crate::request::Request;
use crate::{SOCKET, stopping_signals, sudo};

/// Has the server run `program`, the path this executable is mounted over, with our arguments, environment,
/// working directory, stdin, stdout and stderr; exits with its status
pub fn forward(program: PathBuf, helper: &OsStr) -> Result<ExitCode> {
    let socket = env::var_os(SOCKET).with_context(|| format!("{SOCKET} is not set"))?;
    let arguments = sudo::with_store_entry(&program, helper, env::args_os().collect())?;
    let request = Request::current(program, arguments)?.encode();
    let mut server = UnixStream::connect(&socket).context("connecting to the server")?;
    // the program shares our process group and gets the terminal's signals itself
    for terminal_signal in [Signal::SIGINT, Signal::SIGQUIT] {
        unsafe { signal(terminal_signal, SigHandler::SigIgn) }?;
    }
    let length = (request.len() as u64).to_le_bytes();
    sendmsg::<()>(
        server.as_raw_fd(),
        &[IoSlice::new(&length)],
        &[ControlMessage::ScmRights(&[0, 1, 2])],
        MsgFlags::empty(),
        None,
    )?;
    server.write_all(&request)?;
    relay_stopping_signals(&server)?;
    let mut status = [0];
    server
        .read_exact(&mut status)
        .context("the server closed the connection")?;
    Ok(ExitCode::from(status[0]))
}

/// `SIGTERM` and `SIGHUP` go to the server as one byte, which signals the program: dying would only leave it
/// running
fn relay_stopping_signals(server: &UnixStream) -> Result<()> {
    let stopping = stopping_signals();
    // blocked before the thread starts, so that it alone takes them
    stopping.thread_block()?;
    let mut server = server.try_clone()?;
    thread::spawn(move || {
        while let Ok(signal) = stopping.wait() {
            if server.write_all(&[signal as u8]).is_err() {
                break;
            }
        }
    });
    Ok(())
}
