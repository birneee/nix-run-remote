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
    info!("evaluating {}", args.installable);
    let program = resolve::build(&local, &args.installable)?;
    info!("program {}", program.path);
    debug!("built {:?}", program.roots);

    let host_nix = HostNix::install(&ssh, &host)?;
    info!("copying to the host");
    let store_url = host_nix.store_url(&args.host);
    let mut copy = vec!["copy", "--to", &store_url];
    copy.extend(program.roots.iter().map(String::as_str));
    if !local.command(&copy).status()?.success() {
        bail!("copying to '{}' failed", args.host);
    }
    // TODO a temporary root on the host until the program runs
    if let Some(link) = &args.out_link {
        ssh.run(&host_nix.add_root_command(&program.store_path, link))?;
    }
    if args.no_exec {
        if args.out_link.is_none() {
            eprintln!("warning: outputs are not rooted; use '--out-link <path>' to keep them");
        }
        return Ok(ExitCode::SUCCESS);
    }

    let setuid_helper = if args.host_setuid {
        host_nix.install_setuid_helper(&ssh, args.sudo_store)?
    } else {
        None
    };
    // TODO forward Ctrl-C as SIGINT to the program if stdin is not a terminal (no `ssh -t`)
    let status = ssh
        .interactive_command(&host_nix.shell_command(
            &program.store_path,
            &program.path,
            &args.args,
            setuid_helper.as_ref(),
        ))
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
