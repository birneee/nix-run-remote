# neovim-with-config

Neovim with its configuration and plugins built in: your editor setup on any host, without dotfiles there.

```console
$ nrr alice@server ./examples/neovim-with-config -- notes.txt
```

Relative paths start in the home directory on the host. Edit `customRC` and `packages` in
[flake.nix](flake.nix) for your own setup.
