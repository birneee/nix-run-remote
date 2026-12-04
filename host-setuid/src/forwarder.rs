use std::env;
use std::ffi::OsStr;
use std::io::{IoSlice, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use nix::sys::signal::{SigHandler, Signal, signal};
use nix::sys::socket::{ControlMessage, MsgFlags, sendmsg};

use crate::request::Request;
use crate::{SOCKET, sudo};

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
    let mut status = [0];
    server
        .read_exact(&mut status)
        .context("the server closed the connection")?;
    Ok(ExitCode::from(status[0]))
}
