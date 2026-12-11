# Design

## Background

- `nix run` only executes locally, upstream rejected remote execution ([NixOS/nix#6317](https://github.com/NixOS/nix/issues/6317)).
- Nix needs no daemon: `--store local?root=<dir>` opens the store in-process, and `nix shell` mounts such a store
  at `/nix/store` in a user namespace.

## Decisions

- **Same meanings as `nix`**: flags shared with `nix run` mean the same; the host is an argument as for ssh,
  not `--store`, which in Nix selects the store to build and run in. ssh options come from the ssh config.
- **nixpkgs' static `nix` on both sides**: `nix eval`/`nix build` locally, `nix-store --serve` for copying,
  `nix-store --realise --add-root` for roots, `nix shell <store paths> --command` for running: the main
  program, or with `-c` a command with every installable's program's store path on `PATH`, as `nix shell`.
  The installables resolve as for `nix run`, apps included; store paths, as `nix shell` takes them, only with `-c`.
- **`nix` embedded**: the static binary is 41 MB, `nrr` with it 44 MB; references stripped, registered with
  `nix-store --load-db`.
- **Locally Nix's default store**: the daemon's, `/nix/store` if writable, or without `/nix` the own store.
- **On the host the Nix daemon if it trusts the user**, as `nrr` adds unsigned paths, otherwise the own store.
- **The own store is Nix's default without `/nix`**, `${NIX_DATA_HOME:-$XDG_DATA_HOME/nix}/root`, with the
  logical store dir `/nix/store`; shared with a Nix used by the user directly.
- **`nix-store --serve`** on the host: runs as the user, imports unsigned paths.
- **Overlay or chroot**, as `nix shell` does: the host's own `/nix/store` stays visible.
- **The host never substitutes** (`--option substituters ''`).
- **Exit status**: usage error → 2, error before the program → 1, program → its status, lost connection → 255.
- **Program resolution as `nix run`** (`nix/src/nix/app.cc`); only the outputs in the program's string context are built.
- **The program ends with the connection**: sshd signals a command only through a pty, which hangs up on a
  lost connection; without one (`ssh -tt` mixes stderr into stdout and alters binary data), it only closes
  the pipes. So the embedded helper ([host-setuid/](../host-setuid)) runs the program as `run`, notices the
  error on its stdout and sends `SIGHUP` to the program and its descendants. `ssh` ends with `nrr`
  (`PR_SET_PDEATHSIG`), also when `nrr` is killed. No signals are forwarded: `ssh` never sends the
  protocol's `signal` request, also not through its control master (`PROTOCOL.mux`: "XXX send signals via
  mux").

## Stores

```mermaid
flowchart TD
    local{{local}} --> default["Nix's default store"]
    default -->|daemon socket| daemon[the daemon's store]
    default -->|writable /nix| nixstore["/nix/store"]
    default -->|no /nix| own["own store, ~/.local/share/nix/root"]
    host{{host}} --> trusted{daemon trusts the user?}
    trusted -->|yes| daemon2[the daemon's store]
    trusted -->|"no, or no daemon"| own2["own store, ~/.local/share/nix/root"]
```

Files on a machine without Nix, with the default `XDG_DATA_HOME`:

```
~/.local/share/
├── nix/root/nix/store/…-nix-static-<version>/bin/{nix,nix-store}   static nix, registered in the own store
├── nix/root/nix/store/…                                             copied programs
├── nix/root/nix/var/nix/                                            store database, GC roots
├── nix-run-remote/nix -> /nix/store/…-nix-static-<version>          GC root, marks nix as installed
└── nix-run-remote/prepared/<store path name>                        GC roots of copied programs until they run
```

## Running

`nix shell` on the own store enters a user namespace in which `/nix/store` is:

```mermaid
flowchart LR
    store{{store on the host}} -->|the daemon's| real[the real /nix/store, nothing mounted]
    store -->|own, /nix exists| overlay["overlay: lowerdir=/nix/store:own store"]
    store -->|own, no /nix| bind["bind mount of the own store, in a chroot"]
```

## Setuid programs

In a user namespace the kernel ignores setuid and setgid bits and file capabilities of files whose owner is
not mapped, and an unprivileged user can only map their own id. So `sudo` cannot work inside; it has to run
outside, as `flatpak-spawn --host` does it. `--host-setuid` is opt-in, with an embedded helper
([host-setuid/](../host-setuid)) in several roles:

```mermaid
flowchart LR
    server["server"] --> setup
    subgraph outer [user namespace of the setup]
        setup["setup: bind mounts"] --> shell
        subgraph namespace [user namespace of nix shell]
            shell["nix shell"] --> program
            program --> forwarder["forwarder, mounted over sudo, …"]
        end
    end
    forwarder -->|"Unix socket, SCM_RIGHTS"| server
    server --> real["the real sudo, outside"]
```

- **Setup** runs around `nix shell`, in an own user namespace: the one of `nix shell` leaves no capabilities
  to mount, and in its chroot (hosts without `/nix`) the kernel refuses to create a user namespace.
- **The server** runs the program in the forwarder's process group with its stdin, stdout and stderr, so
  `sudo` prompts on the session's terminal. It accepts only connections of its own user and session.
  It holds the program as a pidfd and stops it if the forwarder's connection closes, the command ends, or
  the server gets `SIGHUP` or `SIGTERM`, also from `run` on a lost connection. The forwarder relays the two
  signals as a byte instead of dying.
- Signals go to the program and its descendants, found by their parents in `/proc`. A setuid program that
  sets all its uids to root, like ephx, can't be signalled by us, but ends when its child of our user does.
  Not the forwarder's process group: without job control, it is the server's own.
- Forwarded programs do not see the store: mounting it needs a user namespace or root, and a setuid program
  only has its rights once it runs. They get `NIX_REMOTE` set to nrr's store URL instead, so a program like
  ephx can mount it itself; only they, as inside the namespace `nix` would try to enter the store again.
- **`--sudo-store`**: sudo hands its rights to a command, so the forwarder puts the helper in front of it:
  `sudo <options> <helper> enter <store root> <command>`. As root, the helper mounts the store as `nix shell`
  does, in a mount namespace without a user namespace. Not `sudo nix shell`: as root it also enters a user
  namespace, and takes over the store directory where a `nixbld` group exists.
  The forwarder knows all of sudo's options and fails for a call it cannot give the store (another user or
  group, a shell without command, an unknown option) instead of running it without.

## Roadmap

- Build on the host (`--build-store`, [NixOS/nix#5025](https://github.com/NixOS/nix/issues/5025)).
- Other architectures, `--system`.
- Garbage collection on the host (`min-free`/`max-free`, `--gc`).
- Copy output files back (`--fetch`).
- Environment flags as Nix's `MixEnvironment` (`-i`, `-k`, `-s`, `-u`).
- A hint when unprivileged user namespaces are disabled.
- Output like nh.

## Alternatives

- **Own agent with the Nix C API**: needs a static C++ build, duplicates `nix`, and the C API cannot lock flakes
  with registries.
- **rsync of store paths**: no store database on the host, so no validity, atomic imports or GC.
- **`systemd-run --user` for setuid programs**, instead of the own server: needs a systemd user session,
  gives the program a new terminal and filters the environment.

## Prior art

deploy-rs, colmena, nixos-rebuild-ng (`--target-host`, ssh `ControlMaster`), nix-portable (rootless store).
