# Contributing

## Development

```sh
nix develop
cargo build
cargo test
cargo clippy --all-targets
cargo fmt
git ls-files '*.nix' | xargs nixfmt
```

`nix build` builds the static package.

[host-setuid/](host-setuid) is an own crate, embedded in `nrr` as the dev shell and the package build it;
run the cargo commands there too.

## Code

```mermaid
flowchart LR
    main["main.rs: logging, exit codes"] --> args["args.rs: CLI"]
    main --> client["client.rs: the steps of a run"]
    client --> resolve["resolve.rs + resolve.nix: installable to program, build"]
    client --> host["host.rs: store choice, commands on the host"]
    client --> ssh["ssh.rs: multiplexed ssh, host probe"]
    host --> setuid["host_setuid.rs: installs the helper of host-setuid/"]
    setuid --> nix
    resolve --> nix["nix.rs: embedded nix, install, local nix"]
    host --> nix
    host --> ssh
    ssh --> nix
```

## Tests

- `cargo test`: argument validation, host commands, installing `nix` into a store.
- `nix flake check`: VM tests from a NixOS and an Alpine client (`checks.x86_64-linux.{nixos,alpine}-client`)
  to NixOS and Alpine hosts; need KVM, run in parallel. They cover `--host-setuid` with `sudo` on the NixOS
  host and with a setuid program on the Alpine host.

```mermaid
flowchart LR
    subgraph clientvm [client VM, one per check]
        nixos["nixos-client: root, Nix daemon"]
        alpine["alpine-client: alice, no Nix (nspawn)"]
    end
    subgraph hostvm [host VM]
        trusted["alice: trusted by the daemon, daemon's store"]
        untrusted["bob: untrusted, own store, overlay"]
        alpinehost["Alpine on port 2222, alice: no Nix, own store, bind mount (nspawn)"]
    end
    clientvm -- "ssh, to each host user" --> hostvm
```

[CI](.github/workflows/ci.yml) checks formatting, clippy, the unit tests and the build on x86_64 and aarch64,
and runs the VM test on x86_64.

## Conventions

- Flags shared with `nix run` mean what they mean in Nix.
- Usage errors come from clap (`value_parser`, `conflicts_with`), with a unit test per rule.
- Host commands are built in [src/host.rs](src/host.rs) and [src/nix.rs](src/nix.rs), quoted with `shell-escape`, and unit tested.
- Open issues are `TODO` comments; larger ones are on the [roadmap](docs/design.md#roadmap).
