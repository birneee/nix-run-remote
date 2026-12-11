<img src="assets/logo.svg" alt="" width="96" align="right">

# nix-run-remote

Run your favorite tools everywhere ❄️

`nrr` runs a flake app or package on a remote Linux host, like `nix run`; with `-c`, a command, like `nix shell`.
No Nix installation, root or trusted user needed on either side; the host needs ssh and unprivileged user namespaces.

```console
$ nrr alice@server nixpkgs#pfetch                   # OS, kernel, uptime and memory of the host
$ nrr alice@server nixpkgs#htop                     # interactive
$ nrr alice@server nixpkgs#neovim -- notes.txt      # with arguments
$ nrr alice@server ./experiment -- --runs 10        # a flake in a local directory
$ nrr alice@server nixpkgs#iperf3 nixpkgs#jq -c sh -c 'iperf3 -c peer -J | jq .end'   # a command, both on PATH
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
    nrr->>host: nix shell store-paths --command program args
    host-->>nrr: stdin, stdout, stderr and the exit status, with a terminal if stdin is one
```

On the host, the own store, if used, is mounted at `/nix/store` in a user namespace; see [design](docs/design.md#running).

## Usage

```
nrr <[user@]host[:port]> <installable> [--no-exec] [-o <path>] [--host-setuid [--sudo-store]] [-- <args>...]
nrr <[user@]host[:port]> <installable>... [-o <path>] [--host-setuid [--sudo-store]] -c <command> [<args>...]
```

- `<host>`: as for ssh; keys, compression etc. come from `~/.ssh/config`.
- `-c, --command`: run the command, found in `PATH` with every installable's `bin` first, as `nix shell`;
  the host's tools stay usable. Everything after it belongs to the command. `-o` takes one installable.
  A store path as installable is not evaluated, e.g. built once for several hosts:
  `p=$(nix build --no-link --print-out-paths .#tool); for h in a b; do nrr $h $p -c tool; done`.
- `--no-exec`: build and copy only; the copy stays protected from garbage collection until it runs.
- `-o, --out-link <path>`: absolute path of a GC root on the host.
- `--host-setuid`, `--sudo-store`: for `sudo` and other setuid programs, see below.

When `nrr` ends, also when killed, or the connection is lost, the program on the host gets `SIGHUP`.

`RUST_LOG=info` (or `debug`) shows what `nrr` does.

### sudo

The own store's user namespace takes the rights of setuid programs: `sudo` fails.

- `--host-setuid`: the setuid programs in `PATH` and the system directories run outside of the namespace
  instead, on the same terminal. There they see the host but not `/nix/store`.
- `--sudo-store`, with it: `sudo` runs its command as root with the store at `/nix/store`, so
  `sudo tool-of-the-flake` works. sudo then runs a helper of `nrr`, which sudoers rules for single commands
  do not allow.

With `--sudo-store`, a `sudo` call does one of three things:

| `sudo` call | Result |
|---|---|
| a command as root: `sudo tool`, `sudo -u root tool`, `sudo -i tool` | runs with the store |
| no command: `-v`, `-l`, `-k`, `-K`, `-e`, `-V`, `--help` | unchanged |
| another user or group (`-u`, `-g`), a shell without command (`-i`, `-s`), unknown options | fails with status 126: only root can mount the store |

The command itself comes from the `PATH` of the caller; what it starts is found with sudo's `PATH`.

Forwarded programs get the arguments, environment, working directory, stdin, stdout and stderr, and
`NIX_REMOTE` naming the own store unless it is set, which tools like ephx use to show the store. `SIGTERM`
and `SIGHUP` to a forwarded program reach the real one. If the forwarder is killed, the program `nrr` runs
ends, or the ssh connection is lost, the real program gets `SIGTERM`, and `SIGKILL` 15 s later. These signals
also go to the processes it started, which stops programs that keep the caller from signalling them,
like ephx: their child of the caller's user ends. A program
started without the environment (`env -i sudo`) is not forwarded.

## Limitations

- Builds are local; the host must have the local architecture.
- Without Nix, local builds need unprivileged user namespaces.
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
