# nix-run-remote

> ⚠️ This code is very experimental

Run any nix program on a remote machine.
Nix packages are built on the local machine and copied to the remote machines nix store.

```sh
nix-run-remote -s 'user@host' 'nixpkgs#hello'
```
