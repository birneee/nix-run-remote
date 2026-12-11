use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};

use crate::resolve::is_store_path;

/// Run a flake app or package on a remote host, like `nix run`; with `--command`, like `nix shell`
#[derive(Parser, Debug)]
#[command(name = "nrr", version)]
pub struct Args {
    /// The host, as for ssh: `[user@]host[:port]`
    #[arg(value_parser = host)]
    pub host: String,

    /// Flake installables, e.g. `nixpkgs#hello`; several, or store paths, only with `--command`
    #[arg(required = true)]
    pub installables: Vec<String>,

    /// Run this command with every installable's `bin` on `PATH`; takes the rest of the command line
    #[arg(short, long, num_args = 1.., allow_hyphen_values = true, value_name = "CMD")]
    pub command: Option<Vec<String>>,

    // TODO `--build-store`, building on the host; builds are local for now
    /// Build and copy to the host, but do not run
    #[arg(long, conflicts_with_all = ["args", "command"])]
    pub no_exec: bool,

    /// Run setuid programs like `sudo` outside of the store's user namespace; they do not see `/nix/store`
    #[arg(long, conflicts_with = "no_exec")]
    pub host_setuid: bool,

    /// With `--host-setuid`: `sudo` runs its command as root with the store at `/nix/store`
    #[arg(long, requires = "host_setuid")]
    pub sudo_store: bool,

    /// Absolute path of a GC root on the host
    #[arg(short, long, value_parser = absolute_path)]
    pub out_link: Option<String>,

    /// Arguments for the program
    #[arg(last = true)]
    pub args: Vec<String>,
}

impl Args {
    pub fn parse_checked() -> Self {
        Self::try_parse_checked(std::env::args_os()).unwrap_or_else(|error| error.exit())
    }

    fn try_parse_checked<I: IntoIterator<Item = T>, T: Into<std::ffi::OsString> + Clone>(
        arguments: I,
    ) -> Result<Self, clap::Error> {
        let args = Self::try_parse_from(arguments)?;
        // only `nix shell` takes several
        if args.installables.len() > 1 && args.command.is_none() {
            return Err(Self::command().error(
                ErrorKind::TooManyValues,
                "several installables need '--command'",
            ));
        }
        // only `nix shell` takes store paths
        if args.command.is_none()
            && !args.no_exec
            && args
                .installables
                .iter()
                .any(|installable| is_store_path(installable))
        {
            return Err(Self::command().error(
                ErrorKind::ArgumentConflict,
                "a store path needs '--command'",
            ));
        }
        if args.installables.len() > 1 && args.out_link.is_some() {
            return Err(Self::command().error(
                ErrorKind::ArgumentConflict,
                "'--out-link' takes one installable",
            ));
        }
        Ok(args)
    }
}

/// used as the authority of `ssh://` URLs; `#` catches a swapped installable
fn host(value: &str) -> Result<String, String> {
    if value.is_empty() || value.contains(['?', '/', '#']) {
        return Err("must be '[user@]host[:port]'".to_owned());
    }
    Ok(value.to_owned())
}

fn absolute_path(value: &str) -> Result<String, String> {
    if !value.starts_with('/') {
        return Err("must be an absolute path on the host".to_owned());
    }
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<Args, String> {
        Args::try_parse_checked([&["nrr"], arguments].concat()).map_err(|error| error.to_string())
    }

    #[test]
    fn parses_installables_and_command() {
        let args = parse(&[
            "remote",
            "nixpkgs#hello",
            "nixpkgs#cowsay",
            "-c",
            "sh",
            "-c",
            "hello | cowsay",
        ])
        .unwrap();
        assert_eq!(args.installables, ["nixpkgs#hello", "nixpkgs#cowsay"]);
        assert_eq!(args.command.unwrap(), ["sh", "-c", "hello | cowsay"]);
    }

    #[test]
    fn leaves_options_after_the_command_to_it() {
        let args = parse(&[
            "remote",
            "nixpkgs#hello",
            "--host-setuid",
            "--command",
            "sh",
            "-c",
            "x",
            "--no-exec",
            "--",
            "y",
        ])
        .unwrap();
        assert!(args.host_setuid && !args.no_exec);
        assert_eq!(
            args.command.unwrap(),
            ["sh", "-c", "x", "--no-exec", "--", "y"]
        );
    }

    #[test]
    fn takes_several_installables_only_with_a_command() {
        let error = parse(&["remote", "nixpkgs#hello", "nixpkgs#cowsay"]).unwrap_err();
        assert!(
            error.contains("several installables need '--command'"),
            "{error}"
        );
        let error =
            parse(&["remote", "nixpkgs#a", "nixpkgs#b", "-o", "/r", "-c", "sh"]).unwrap_err();
        assert!(
            error.contains("'--out-link' takes one installable"),
            "{error}"
        );
        assert!(parse(&["remote", "nixpkgs#hello", "-o", "/r", "-c", "hello"]).is_ok());
    }

    #[test]
    fn takes_store_paths_only_with_a_command() {
        let store_path = "/nix/store/x-hello";
        let error = parse(&["remote", store_path]).unwrap_err();
        assert!(error.contains("a store path needs '--command'"), "{error}");
        assert!(parse(&["remote", store_path, "-c", "hello"]).is_ok());
        assert!(parse(&["remote", store_path, "--no-exec"]).is_ok());
    }

    #[test]
    fn passes_a_command_after_the_separator_to_the_program() {
        assert!(
            parse(&["remote", "nixpkgs#hello", "--", "x", "-c", "sh"])
                .is_ok_and(|args| args.command.is_none())
        );
    }

    #[test]
    fn parses_host_installable_and_program_args() {
        let args = parse(&[
            "user@remote:2222",
            "nixpkgs#hello",
            "--",
            "--greeting",
            "hi",
        ])
        .unwrap();
        assert_eq!(args.host, "user@remote:2222");
        assert_eq!(args.installables, ["nixpkgs#hello"]);
        assert_eq!(args.args, ["--greeting", "hi"]);
    }

    #[test]
    fn requires_host_and_installable() {
        assert!(parse(&["remote"]).is_err());
    }

    #[test]
    fn rejects_hosts_that_are_urls_or_installables() {
        for host in ["ssh://remote", "remote?compress=true", "nixpkgs#hello", ""] {
            let error = parse(&[host, "nixpkgs#hello"]).unwrap_err();
            assert!(error.contains("must be '[user@]host[:port]'"), "{error}");
        }
    }

    #[test]
    fn rejects_relative_out_link() {
        let error = parse(&["remote", "nixpkgs#hello", "-o", "result"]).unwrap_err();
        assert!(
            error.contains("must be an absolute path on the host"),
            "{error}"
        );
    }

    #[test]
    fn sudo_store_requires_host_setuid_which_requires_exec() {
        let flags = |flags: &[&str]| parse(&[&["remote", "nixpkgs#hello"], flags].concat());
        assert!(flags(&["--host-setuid", "--sudo-store"]).is_ok());
        assert!(flags(&["--sudo-store"]).is_err());
        assert!(flags(&["--host-setuid", "--no-exec"]).is_err());
    }

    #[test]
    fn rejects_program_args_or_a_command_without_exec() {
        assert!(parse(&["remote", "nixpkgs#hello", "--no-exec", "--", "-v"]).is_err());
        assert!(parse(&["remote", "nixpkgs#hello", "--no-exec", "-c", "sh"]).is_err());
    }
}
