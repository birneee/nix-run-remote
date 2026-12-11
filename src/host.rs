use std::process::{Output, Stdio};

use anyhow::Result;
use log::info;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

use crate::host_setuid;
use crate::nix::{Layout, quote};
use crate::ssh::{Host, Ssh};

const DAEMON_INFO: &[&str] = &["store", "info", "--store", "daemon", "--json"];

pub struct HostNix {
    layout: Layout,
    store: String,
}

/// The installed helper: runs the program, and with `--host-setuid` setuid programs outside of the user
/// namespace
pub struct Helper {
    path: String,
    /// `--host-setuid`
    host_setuid: bool,
    /// `--sudo-store`
    sudo_store: bool,
}

impl HostNix {
    /// Installs the embedded `nix` in the own store on the host unless it is there already, and selects the store:
    /// the Nix daemon's if it accepts unsigned paths from the user, otherwise the own store
    pub fn install(ssh: &Ssh, host: &Host) -> Result<Self> {
        let layout = host.layout.clone();
        layout.install(ssh)?;
        let info = ssh
            .command(&shell_words(&nix_words(&layout, "nix", DAEMON_INFO)))
            .stderr(Stdio::null())
            .output()?;
        let store = if daemon_trusts(&info) {
            "daemon".to_owned()
        } else {
            layout.own_store()
        };
        info!("using the store '{store}' on the host");
        Ok(HostNix { layout, store })
    }

    /// The selected store on the host as an `ssh://` store: `nix-store --serve --write --store <store>`
    pub fn store_url(&self, host: &str) -> String {
        let encode = |value: &str| utf8_percent_encode(value, NON_ALPHANUMERIC).to_string();
        format!(
            "ssh://{host}?remote-program={}&remote-store={}",
            encode(&self.layout.tool("nix-store")),
            encode(&self.store)
        )
    }

    /// GC root keeping a copied store path until it runs; after `--no-exec`, until the next run
    pub fn prepared_root(&self, store_path: &str) -> String {
        let name = store_path.rsplit('/').next().unwrap_or(store_path);
        format!("{}/prepared/{name}", self.layout.data_dir)
    }

    pub fn add_root_command(&self, store_path: &str, link: &str) -> String {
        let realise = self.command("nix-store", &["--realise", store_path, "--add-root", link]);
        format!("{realise} > /dev/null")
    }

    pub fn install_helper(&self, ssh: &Ssh, host_setuid: bool, sudo_store: bool) -> Result<Helper> {
        Ok(Helper {
            path: host_setuid::install(&self.layout, ssh)?,
            // not needed for the daemon's store, where nothing is mounted
            host_setuid: host_setuid && self.store != "daemon",
            sudo_store,
        })
    }

    /// `nix shell <store paths> --command <command>`, run by the helper, which removes the `prepared` roots
    /// afterwards. With `--host-setuid`, it also serves and sets up around it: in the chroot of `nix shell` it
    /// could not create its user namespace
    pub fn shell_command(
        &self,
        store_paths: &[&str],
        command: &[String],
        helper: &Helper,
        prepared: &[String],
    ) -> String {
        let mut arguments = vec!["shell"];
        arguments.extend(store_paths);
        arguments.push("--command");
        arguments.extend(command.iter().map(String::as_str));
        let shell = self.command("nix", &arguments);
        let mut around = vec![helper.path.as_str(), "run"];
        around.extend(prepared.iter().map(String::as_str));
        around.push("--");
        if helper.host_setuid {
            around.extend([&helper.path, "serve", &self.store, &helper.path, "setup"]);
            if helper.sudo_store {
                around.extend(["--sudo-store", &self.layout.store_root]);
            }
        }
        let around = around.iter().map(|word| quote(word)).collect::<Vec<_>>();
        format!("{} {shell}", around.join(" "))
    }

    fn command(&self, tool: &str, arguments: &[&str]) -> String {
        let mut words = vec!["--option", "substituters", "", "--store", &self.store];
        words.extend(arguments);
        shell_words(&nix_words(&self.layout, tool, &words))
    }
}

/// Whether the daemon accepts unsigned paths from the user, from the output of `DAEMON_INFO`
fn daemon_trusts(info: &Output) -> bool {
    info.status.success()
        && serde_json::from_slice::<serde_json::Value>(&info.stdout)
            .is_ok_and(|info| info["trusted"] == true)
}

fn nix_words(layout: &Layout, tool_name: &str, arguments: &[&str]) -> Vec<String> {
    let mut words = vec![layout.tool(tool_name)];
    if tool_name == "nix" {
        words.extend([
            "--extra-experimental-features".to_owned(),
            "nix-command".to_owned(),
        ]);
    }
    words.extend(arguments.iter().map(|argument| argument.to_string()));
    words
}

fn shell_words(words: &[String]) -> String {
    words
        .iter()
        .map(|word| quote(word))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nix::NIX_PACKAGE;

    const ROOT: &str = "/home/u/.local/share/nix/root";

    fn host_nix(store: &str) -> HostNix {
        HostNix {
            layout: Layout {
                store_root: ROOT.to_owned(),
                data_dir: "/home/u/.local/share/nix-run-remote".to_owned(),
            },
            store: store.to_owned(),
        }
    }

    #[test]
    fn uses_a_daemon_that_trusts_the_user() {
        use std::os::unix::process::ExitStatusExt;
        let output = |code, stdout: &str| Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: stdout.into(),
            stderr: Vec::new(),
        };
        assert!(daemon_trusts(&output(
            0,
            r#"{"trusted":true,"url":"daemon"}"#
        )));
        assert!(!daemon_trusts(&output(
            0,
            r#"{"trusted":false,"url":"daemon"}"#
        )));
        assert!(!daemon_trusts(&output(1, "")));
    }

    fn helper(host_setuid: bool, sudo_store: bool) -> Helper {
        Helper {
            path: "/data/a helper".to_owned(),
            host_setuid,
            sudo_store,
        }
    }

    #[test]
    fn builds_shell_command() {
        assert_eq!(
            host_nix(&format!("local?root={ROOT}")).shell_command(
                &["/nix/store/x-hello"],
                &["/nix/store/x-hello/bin/hello".to_owned(), "a b".to_owned()],
                &helper(false, false),
                &["/data/prepared/x-hello".to_owned()]
            ),
            format!(
                "'/data/a helper' run /data/prepared/x-hello -- \
                 {ROOT}{NIX_PACKAGE}/bin/nix --extra-experimental-features nix-command \
                 --option substituters '' --store 'local?root={ROOT}' \
                 shell /nix/store/x-hello --command /nix/store/x-hello/bin/hello 'a b'"
            )
        );
    }

    #[test]
    fn builds_shell_command_with_several_store_paths() {
        let command = ["sh", "-c", "hello | cowsay"].map(str::to_owned);
        assert_eq!(
            host_nix("daemon").shell_command(
                &["/nix/store/x-hello", "/nix/store/y-cowsay"],
                &command,
                &helper(false, false),
                &[]
            ),
            format!(
                "'/data/a helper' run -- \
                 {ROOT}{NIX_PACKAGE}/bin/nix --extra-experimental-features nix-command \
                 --option substituters '' --store daemon \
                 shell /nix/store/x-hello /nix/store/y-cowsay --command sh -c 'hello | cowsay'"
            )
        );
    }

    #[test]
    fn builds_shell_command_with_host_setuid() {
        let command = |sudo_store| {
            host_nix(&format!("local?root={ROOT}")).shell_command(
                &["/nix/store/x-sh"],
                &["sh".to_owned()],
                &helper(true, sudo_store),
                &[],
            )
        };
        // the server gets the store as nix does, for `NIX_REMOTE`
        let expected = |setup: &str| {
            format!(
                "'/data/a helper' run -- '/data/a helper' serve 'local?root={ROOT}' '/data/a helper' {setup} \
                 {ROOT}{NIX_PACKAGE}/bin/nix --extra-experimental-features nix-command \
                 --option substituters '' --store 'local?root={ROOT}' \
                 shell /nix/store/x-sh --command sh"
            )
        };
        assert_eq!(command(false), expected("setup"));
        assert_eq!(
            command(true),
            expected(&format!("setup --sudo-store {ROOT}"))
        );
    }

    #[test]
    fn builds_add_root_command() {
        assert_eq!(
            host_nix("daemon").add_root_command("/nix/store/x-hello", "/home/u/hello"),
            format!(
                "{ROOT}{NIX_PACKAGE}/bin/nix-store --option substituters '' --store daemon \
                 --realise /nix/store/x-hello --add-root /home/u/hello > /dev/null"
            )
        );
    }

    #[test]
    fn builds_store_url() {
        let url = host_nix(&format!("local?root={ROOT}")).store_url("u@host:2222");
        let (authority, query) = url.split_once('?').unwrap();
        let parameters = query
            .split('&')
            .map(|parameter| {
                let (name, value) = parameter.split_once('=').unwrap();
                (
                    name,
                    percent_encoding::percent_decode_str(value)
                        .decode_utf8_lossy()
                        .into_owned(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(authority, "ssh://u@host:2222");
        assert_eq!(
            parameters,
            [
                (
                    "remote-program",
                    format!("{ROOT}{NIX_PACKAGE}/bin/nix-store")
                ),
                ("remote-store", format!("local?root={ROOT}")),
            ]
        );
    }
}
