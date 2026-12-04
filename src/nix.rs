use std::borrow::Cow;
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, bail};
use log::{debug, info};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use shell_escape::unix::escape;

pub const NIX_PACKAGE: &str = env!("NRR_NIX");
/// static: a const would be copied to every use
pub static NIX_BINARY: &[u8] = include_bytes!(concat!(env!("NRR_NIX"), "/bin/nix"));
/// `nix-store --load-db` input registering `NIX_PACKAGE` in a store, from `closureInfo`
const NIX_REGISTRATION: &str = include_str!(env!("NRR_NIX_REGISTRATION"));

/// encoded in a URL query value: all but the unreserved characters and `/`
const QUERY_VALUE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'/');

/// Shell command printing the lines of a `Layout`, with the data directories as Nix derives them
pub const LAYOUT_PROBE: &str = r#"data="${XDG_DATA_HOME-$HOME/.local/share}" && printf '%s\n' "${NIX_DATA_HOME-$data/nix}/root" "$data/nix-run-remote""#;

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// root of the own store, where Nix puts its store without `/nix`
    pub store_root: String,
    pub data_dir: String,
}

impl Layout {
    pub fn from_lines(lines: &[&str]) -> Result<Self> {
        let [store_root, data_dir] = lines else {
            bail!("unexpected output of the layout probe: {lines:?}");
        };
        Ok(Layout {
            store_root: store_root.to_string(),
            data_dir: data_dir.to_string(),
        })
    }

    fn local() -> Result<Self> {
        let output = LocalShell.shell(LAYOUT_PROBE).output()?;
        let output =
            String::from_utf8(output.stdout).context("layout probe output is not UTF-8")?;
        Self::from_lines(&output.lines().collect::<Vec<_>>())
    }

    /// physical path of a tool of the static `nix` in the own store, run outside of it
    pub fn tool(&self, name: &str) -> String {
        format!("{}{NIX_PACKAGE}/bin/{name}", self.store_root)
    }

    // TODO a store root with spaces breaks: `remote-program` is split at whitespace
    pub fn own_store(&self) -> String {
        format!(
            "local?root={}",
            utf8_percent_encode(&self.store_root, QUERY_VALUE)
        )
    }

    fn gc_root(&self) -> String {
        format!("{}/nix", self.data_dir)
    }

    pub fn install(&self, shell: &impl Shell) -> Result<()> {
        let store = self.own_store();
        if shell.shell(&self.installed_condition()).status()?.success() {
            debug!("nix is installed in '{store}'");
            return Ok(());
        }
        info!(
            "installing nix ({} MB) in '{store}'",
            NIX_BINARY.len() / 1_000_000
        );
        let status = shell.pipe(&self.install_script(), NIX_BINARY)?;
        if !status.success() {
            bail!("installing nix in '{store}' failed with {status}");
        }
        Ok(())
    }

    /// POSIX shell script installing the static `nix` from stdin into the own store: read-only, registered,
    /// and the GC root last; one line, as csh login shells reject quoted newlines
    fn install_script(&self) -> String {
        let package = quote(&format!("{}{NIX_PACKAGE}", self.store_root));
        let bin = format!("{package}/bin");
        let nix_store = format!("{bin}/nix-store --store {}", quote(&self.own_store()));
        let data_dir = quote(&self.data_dir);
        let gc_root = quote(&self.gc_root());
        let registration = NIX_REGISTRATION
            .lines()
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "mkdir -p {bin} {data_dir} && chmod u+w {package} {bin} \
             && cat > {bin}/nix.$$ && chmod 555 {bin}/nix.$$ && mv {bin}/nix.$$ {bin}/nix \
             && ln -sfn nix {bin}/nix-store && chmod 555 {bin} {package} \
             && printf '%s\\n' {registration} | {nix_store} --load-db \
             && {nix_store} --realise {NIX_PACKAGE} --add-root {gc_root} > /dev/null"
        )
    }

    /// the GC root marks a finished install, the binary that the store still exists
    fn installed_condition(&self) -> String {
        format!(
            "test \"$(readlink {})\" = {NIX_PACKAGE} && test -x {}",
            quote(&self.gc_root()),
            quote(&self.tool("nix"))
        )
    }
}

pub fn quote(word: &str) -> String {
    escape(Cow::from(word)).into_owned()
}

pub trait Shell {
    fn shell(&self, script: &str) -> Command;

    /// runs `script` with `input` as stdin
    fn pipe(&self, script: &str, input: &[u8]) -> Result<ExitStatus> {
        let mut process = self.shell(script).stdin(Stdio::piped()).spawn()?;
        process
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(input)?;
        Ok(process.wait()?)
    }
}

pub struct LocalShell;

impl Shell for LocalShell {
    fn shell(&self, script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }
}

/// `nix` on this machine, on Nix's default store: the daemon's, `/nix/store`, or without `/nix` the own store
// TODO an existing `/nix` without a running daemon fails, fall back to the own store
pub struct LocalNix {
    nix: String,
}

impl LocalNix {
    pub fn new() -> Result<Self> {
        let in_nix_store = format!("{NIX_PACKAGE}/bin/nix");
        let nix = if Path::new(&in_nix_store).exists() {
            in_nix_store
        } else {
            let layout = Layout::local()?;
            layout.install(&LocalShell)?;
            layout.tool("nix")
        };
        Ok(LocalNix { nix })
    }

    pub fn command(&self, arguments: &[&str]) -> Command {
        debug!("nix {}", arguments.join(" "));
        let mut command = Command::new(&self.nix);
        command.args(["--extra-experimental-features", "nix-command flakes"]);
        command.args(arguments);
        command
    }

    pub fn output(&self, arguments: &[&str]) -> Result<String> {
        let output = self
            .command(arguments)
            .stderr(Stdio::inherit())
            .output()
            .with_context(|| format!("running {}", self.nix))?;
        if !output.status.success() {
            // nix reports the cause itself, the arguments can be long expressions
            bail!("'nix {}' failed with {}", arguments[0], output.status);
        }
        String::from_utf8(output.stdout).context("output of nix is not UTF-8")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(directory: &Path) -> Layout {
        Layout {
            store_root: directory.join("root").to_str().unwrap().to_owned(),
            data_dir: directory.join("data").to_str().unwrap().to_owned(),
        }
    }

    #[test]
    fn probes_the_layout_as_nix_does() {
        let probe = |variables: &[(&str, &str)]| {
            let output = LocalShell
                .shell(LAYOUT_PROBE)
                .env_remove("XDG_DATA_HOME")
                .env_remove("NIX_DATA_HOME")
                .env("HOME", "/h")
                .envs(variables.iter().copied())
                .output()
                .unwrap();
            let output = String::from_utf8(output.stdout).unwrap();
            Layout::from_lines(&output.lines().collect::<Vec<_>>()).unwrap()
        };
        let expected = |store_root: &str, data_dir: &str| Layout {
            store_root: store_root.to_owned(),
            data_dir: data_dir.to_owned(),
        };
        assert_eq!(
            probe(&[]),
            expected("/h/.local/share/nix/root", "/h/.local/share/nix-run-remote")
        );
        assert_eq!(
            probe(&[("XDG_DATA_HOME", "/x")]),
            expected("/x/nix/root", "/x/nix-run-remote")
        );
        assert_eq!(
            probe(&[("XDG_DATA_HOME", "/x"), ("NIX_DATA_HOME", "/n")]),
            expected("/n/root", "/x/nix-run-remote")
        );
    }

    #[test]
    fn encodes_the_store_root() {
        let layout = Layout {
            store_root: "/a%b&c d/root".to_owned(),
            data_dir: String::new(),
        };
        let store = layout.own_store();
        assert_eq!(store, "local?root=/a%25b%26c%20d/root");
        let root = store.strip_prefix("local?root=").unwrap();
        let decoded = percent_encoding::percent_decode_str(root).decode_utf8();
        assert_eq!(decoded.unwrap(), layout.store_root);
    }

    #[test]
    fn installs_nix_in_the_own_store() {
        let directory = tempfile::tempdir().unwrap();
        let layout = layout(directory.path());
        layout.install(&LocalShell).unwrap();
        let valid = Command::new(layout.tool("nix-store"))
            .args([
                "--store",
                &layout.own_store(),
                "--check-validity",
                NIX_PACKAGE,
            ])
            .status()
            .unwrap();
        assert!(valid.success());
        assert_eq!(
            std::fs::read_link(layout.gc_root()).unwrap(),
            Path::new(NIX_PACKAGE)
        );
        let installed = LocalShell
            .shell(&layout.installed_condition())
            .status()
            .unwrap();
        assert!(installed.success());
        // a second install is a no-op, also over read-only store paths
        layout.install(&LocalShell).unwrap();
    }

    #[test]
    fn reinstalls_over_an_unfinished_install() {
        let directory = tempfile::tempdir().unwrap();
        let layout = layout(directory.path());
        // an install that stopped before registering, with read-only store paths
        let package = format!("{}{NIX_PACKAGE}", layout.store_root);
        let bin = format!("{package}/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink("nix", format!("{bin}/nix-store")).unwrap();
        let read_only = |path: &str| {
            std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o555))
                .unwrap()
        };
        read_only(&bin);
        read_only(&package);
        layout.install(&LocalShell).unwrap();
        assert_eq!(
            std::fs::read_link(layout.gc_root()).unwrap(),
            Path::new(NIX_PACKAGE)
        );
    }
}
