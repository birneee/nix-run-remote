//! The embedded helper of `host-setuid/`: runs the program, and with `--host-setuid` setuid programs outside
//! of the user namespace

use anyhow::{Context, Result, bail};
use log::{debug, info};

use crate::nix::{Layout, Shell, quote};

const HELPER_IN_STORE: &str = env!("NRR_HOST_SETUID_BINARY");
static HELPER: &[u8] = include_bytes!(env!("NRR_HOST_SETUID_BINARY"));

/// Installs the helper in the data directory unless it is there already; returns its path.
/// Other builds of it stay: running sessions may use them
pub fn install(layout: &Layout, shell: &impl Shell) -> Result<String> {
    // `<hash>-nrr-host-setuid-<version>` of `/nix/store/<hash>-…/bin/nrr-host-setuid`: a name per build
    let name = HELPER_IN_STORE
        .split('/')
        .nth(3)
        .context("the helper is not from a store")?;
    let helper = format!("{}/{name}", layout.data_dir);
    let path = quote(&helper);
    if shell.shell(&format!("test -x {path}")).status()?.success() {
        debug!("the helper is installed at '{helper}'");
        return Ok(helper);
    }
    info!("installing the helper at '{helper}'");
    // the size check rejects a transfer cut off by a lost connection
    let install = format!(
        "cat > {path}.$$ && test \"$(wc -c < {path}.$$)\" -eq {} && chmod 555 {path}.$$ && mv {path}.$$ {path}",
        HELPER.len()
    );
    let status = shell.pipe(&install, HELPER)?;
    if !status.success() {
        bail!("installing the helper at '{helper}' failed with {status}");
    }
    Ok(helper)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::nix::LocalShell;

    #[test]
    fn installs_the_helper_once() {
        let directory = tempfile::tempdir().unwrap();
        let layout = Layout {
            store_root: String::new(),
            data_dir: directory.path().to_str().unwrap().to_owned(),
        };
        let helper = install(&layout, &LocalShell).unwrap();
        assert_eq!(install(&layout, &LocalShell).unwrap(), helper);
        let usage = Command::new(&helper).output().unwrap();
        assert_eq!(usage.status.code(), Some(126));
        assert!(String::from_utf8_lossy(&usage.stderr).contains("usage"));
    }
}
