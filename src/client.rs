use std::process::ExitCode;

use anyhow::{Result, bail};
use log::{debug, info};

use crate::args::Args;
use crate::host::HostNix;
use crate::nix::LocalNix;
use crate::resolve;
use crate::ssh::{Host, Ssh};

// TODO nicer output, like nh (nix-output-monitor)
pub fn run(args: &Args) -> Result<ExitCode> {
    info!("connecting to '{}'", args.host);
    let ssh = Ssh::new(&args.host)?;
    let host = ssh.probe()?;
    info!("host runs {} on {}", host.os, host.machine);
    check_host(&host, &args.host)?;

    let local = LocalNix::new()?;
    let programs = args
        .installables
        .iter()
        .map(|installable| {
            info!("evaluating {installable}");
            let program = resolve::build(&local, installable)?;
            info!("store path {}", program.store_path);
            debug!("built {:?}", program.roots);
            Ok(program)
        })
        .collect::<Result<Vec<_>>>()?;

    let host_nix = HostNix::install(&ssh, &host)?;
    info!("copying to the host");
    let store_url = host_nix.store_url(&args.host);
    let roots = programs
        .iter()
        .flat_map(|program| program.roots.iter().map(String::as_str))
        .collect::<Vec<_>>();
    let mut copy = vec!["copy", "--to", &store_url];
    copy.extend(&roots);
    if !local.command(&copy).status()?.success() {
        bail!("copying to '{}' failed", args.host);
    }
    // TODO the host's GC may collect between the copy and these roots
    let prepared = roots
        .iter()
        .map(|root| host_nix.prepared_root(root))
        .collect::<Vec<_>>();
    let add_roots = roots
        .iter()
        .zip(&prepared)
        .map(|(root, link)| host_nix.add_root_command(root, link))
        // the parser allows `--out-link` for one installable only
        .chain(
            args.out_link
                .iter()
                .map(|link| host_nix.add_root_command(&programs[0].store_path, link)),
        )
        .collect::<Vec<_>>();
    ssh.run(&add_roots.join(" && "))?;
    if args.no_exec {
        return Ok(ExitCode::SUCCESS);
    }

    let helper = host_nix.install_helper(&ssh, args.host_setuid, args.sudo_store)?;
    let store_paths = programs
        .iter()
        .map(|program| program.store_path.as_str())
        .collect::<Vec<_>>();
    let command = args.command.clone().unwrap_or_else(|| {
        // the parser allows several installables or a store path only with a command
        let program = programs[0].path.clone().expect("a program");
        [vec![program], args.args.clone()].concat()
    });
    let status = ssh
        .interactive_command(&host_nix.shell_command(&store_paths, &command, &helper, &prepared))
        .status()?;
    info!("program exited with {status}");
    // TODO re-raise the signal that killed the program
    Ok(ExitCode::from(status.code().unwrap_or(255) as u8))
}

fn check_host(host: &Host, name: &str) -> Result<()> {
    if host.os != "Linux" {
        bail!(
            "host '{name}' runs '{}'; only Linux hosts are supported",
            host.os
        );
    }
    // TODO install nix built for the host's system, require `--system` for evaluation
    if host.machine != std::env::consts::ARCH {
        bail!(
            "host '{name}' is '{}-linux', nix is only available for '{}-linux'",
            host.machine,
            std::env::consts::ARCH
        );
    }
    Ok(())
}
