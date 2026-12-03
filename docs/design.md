# Design

## Background

- `nix run` only executes locally, upstream rejected remote execution ([NixOS/nix#6317](https://github.com/NixOS/nix/issues/6317)).
- Nix needs no daemon: `--store local?root=<dir>` opens the store in-process, and `nix shell` mounts such a store
  at `/nix/store` in a user namespace.

## Decisions

- **Same meanings as `nix`**: flags shared with `nix run` mean the same; the host is an argument as for ssh,
  not `--store`, which in Nix selects the store to build and run in. ssh options come from the ssh config.
- **nixpkgs' static `nix` on both sides**: `nix eval`/`nix build` locally, `nix-store --serve` for copying,
  `nix-store --realise --add-root` for roots, `nix shell` for running.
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
└── nix-run-remote/nix -> /nix/store/…-nix-static-<version>          GC root, marks nix as installed
```

## Running

`nix shell` on the own store enters a user namespace in which `/nix/store` is:

```mermaid
flowchart LR
    store{{store on the host}} -->|the daemon's| real[the real /nix/store, nothing mounted]
    store -->|own, /nix exists| overlay["overlay: lowerdir=/nix/store:own store"]
    store -->|own, no /nix| bind["bind mount of the own store, in a chroot"]
```

## Roadmap

- Build on the host (`--build-store`, [NixOS/nix#5025](https://github.com/NixOS/nix/issues/5025)).
- Other architectures, `--system`.
- Ctrl-C forwarding if stdin is not a terminal, re-raised signals.
- Garbage collection on the host (`min-free`/`max-free`, `--gc`), a temporary root until the program runs.
- Copy output files back (`--fetch`).
- Environment flags as Nix's `MixEnvironment` (`-i`, `-k`, `-s`, `-u`).
- A hint when unprivileged user namespaces are disabled.
- Output like nh.

## Alternatives

- **Own agent with the Nix C API**: needs a static C++ build, duplicates `nix`, and the C API cannot lock flakes
  with registries.
- **rsync of store paths**: no store database on the host, so no validity, atomic imports or GC.

## Prior art

deploy-rs, colmena, nixos-rebuild-ng (`--target-host`, ssh `ControlMaster`), nix-portable (rootless store).
