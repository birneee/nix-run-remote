use clap::Parser;

/// Run a flake app or package on a remote host, like `nix run`
#[derive(Parser, Debug)]
#[command(name = "nrr", version)]
pub struct Args {
    /// The host, as for ssh: `[user@]host[:port]`
    #[arg(value_parser = host)]
    pub host: String,

    /// Flake installable to run, e.g. `nixpkgs#hello`
    pub installable: String,

    // TODO `--build-store`, building on the host; builds are local for now
    /// Build and copy to the host, but do not run
    #[arg(long, conflicts_with = "args")]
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
        Args::try_parse_from([&["nrr"], arguments].concat()).map_err(|error| error.to_string())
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
        assert_eq!(args.installable, "nixpkgs#hello");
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
    fn rejects_program_args_without_exec() {
        assert!(parse(&["remote", "nixpkgs#hello", "--no-exec", "--", "-v"]).is_err());
    }
}
