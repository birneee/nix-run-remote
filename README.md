<img src="assets/logo.svg" alt="" width="96" align="right">

# nix-run-remote

Run your favorite tools everywhere ❄️

`nrr` runs a flake app or package on a remote Linux host, like `nix run`.
No Nix installation, root or trusted user needed on either side; the host needs ssh and unprivileged user namespaces.

```console
$ nrr alice@server nixpkgs#pfetch                   # OS, kernel, uptime and memory of the host
$ nrr alice@server nixpkgs#htop                     # interactive
$ nrr alice@server nixpkgs#neovim -- notes.txt      # with arguments
$ nrr alice@server ./experiment -- --runs 10        # a flake in a local directory
```

## Examples

Flakes to start from:

- [where](examples/where): shows where it runs
- [neovim-with-config](examples/neovim-with-config): your editor with its configuration
- [webserver-with-resources](examples/webserver-with-resources): a web server with a local page and a fetched image

## How it works

`nrr` embeds a static `nix` (nixpkgs' `pkgsStatic.nix`) and uses it on both sides: with the Nix daemon if usable
(on the host, if it trusts the user), otherwise with an own store where Nix puts it without `/nix`: `~/.local/share/nix/root`, or under `$XDG_DATA_HOME`.

```mermaid
sequenceDiagram
    participant nrr
    participant local as local nix
    participant host as host, over ssh
    nrr->>host: probe: OS, architecture, data directories
    nrr->>local: evaluate and build the program, as nix run resolves it
    nrr->>host: install nix into the own store, unless present
    nrr->>host: choose the store: the daemon's if it trusts the user, else the own store
    local->>host: nix copy, the missing paths only (nix-store --serve)
    nrr->>host: nix shell store-path --command program args
    host-->>nrr: stdin, stdout, stderr and the exit status, with a terminal if stdin is one
```

On the host, the own store, if used, is mounted at `/nix/store` in a user namespace; see [design](docs/design.md#running).

## Usage

```
nrr <[user@]host[:port]> <installable> [--no-exec] [-o <path>] [-- <args>...]
```

- `<host>`: as for ssh; keys, compression etc. come from `~/.ssh/config`.
- `--no-exec`: build and copy only.
- `-o, --out-link <path>`: absolute path of a GC root on the host.

`RUST_LOG=info` (or `debug`) shows what `nrr` does.

## Limitations

- Builds are local; the host must have the local architecture.
- Without Nix, local builds need unprivileged user namespaces.
- If stdin is not a terminal (e.g. piped), Ctrl-C stops `nrr` but not the program on the host.
- The own store on the host needs unprivileged user namespaces; Ubuntu restricts them with AppArmor
  (`sysctl kernel.apparmor_restrict_unprivileged_userns=0` lifts it).
- No garbage collection of the own store on the host. Manually:
  `d=${XDG_DATA_HOME:-~/.local/share}; $d/nix/root$(readlink $d/nix-run-remote/nix)/bin/nix-store --store "local?root=$d/nix/root" --gc`

## Installation

```sh
nix run github:birneee/nix-run-remote -- user@host nixpkgs#hello
```

Without Nix: the static binaries of the [releases](https://github.com/birneee/nix-run-remote/releases).

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/design.md](docs/design.md).

## License

[MIT](LICENSE)
