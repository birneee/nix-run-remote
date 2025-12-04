use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::process::Command;
use clap::Parser;
use regex::Regex;

#[derive(Parser)]
struct Cli {
    #[clap(index=1, help="the nix package to run, e.g. nixpkgs#hello")]
    installable: String,
    #[clap(short='s', long, required=true, help="the ssh host to run it on, e.g. user@host")]
    host: String,
}

fn run_bin_path_from_nix_store(path: &Path) -> PathBuf {
    // todo evaluate run metadata
    let file_name = path.file_name().unwrap();
    let re = Regex::new(r"^(?P<digest>[a-z0-9]{32})-(?P<name>[^-]+)(-(?P<version>[^-]+))?$").unwrap();
    let package_name = re.captures(file_name.to_str().unwrap()).unwrap().get(2).unwrap().as_str();
    path.join("bin").join(package_name)
}

mod tests {
    use std::path::PathBuf;
    use crate::run_bin_path_from_nix_store;

    #[test]
    fn test_run_bin_path_from_nix_store() {
        assert_eq!(run_bin_path_from_nix_store("/nix/store/qd2n20l79aw8k8s4flvv7j2dwfp4ncb2-hello".as_ref()), PathBuf::from("/nix/store/qd2n20l79aw8k8s4flvv7j2dwfp4ncb2-hello/bin/hello"));
        assert_eq!(run_bin_path_from_nix_store("/nix/store/qd2n20l79aw8k8s4flvv7j2dwfp4ncb2-hello-1.0.1".as_ref()), PathBuf::from("/nix/store/qd2n20l79aw8k8s4flvv7j2dwfp4ncb2-hello-1.0.1/bin/hello"));
    }
}

fn main() {
    let cli = Cli::parse();
    println!("evaluate locally:");
    let output = Command::new("nix")
        .arg("eval")
        .arg("--raw")
        .arg(cli.installable)
        .stdout(Stdio::piped())
        .spawn()
        .expect( "failed to execute process")
        .wait_with_output()
        .expect( "failed to wait for process")
        .stdout;
    
    let closure = String::from_utf8(output).unwrap();
    println!("{}", closure);
    
    println!("copy to remote:");
    Command::new("nix")
        .arg("copy")
        .arg("-v")
        .arg("--to")
        .arg(format!("ssh://{}?remote-program=/nix/var/nix/profiles/default/bin/nix-store", cli.host))
        .arg(&closure)
        .stdout(Stdio::inherit())
        .spawn()
        .expect( "failed to execute process")
        .wait()
        .expect( "failed to wait for process");

    let bin_path = run_bin_path_from_nix_store(Path::new(&closure));

    println!("run on remote:");
    Command::new("ssh")
        .arg(cli.host)
        .arg(bin_path.to_str().unwrap())
        .spawn()
        .expect( "failed to execute process")
        .wait()
        .expect( "failed to wait for process");
}
