{
  description = "Neovim with its configuration: an example for nrr";
  inputs.nixpkgs.url = "https://channels.nixos.org/nixos-26.05/nixexprs.tar.zst";
  outputs =
    { nixpkgs, ... }:
    {
      packages = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ] (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.neovim.override {
            configure = {
              customRC = ''
                set number
                set expandtab shiftwidth=2
                colorscheme habamax
              '';
              packages.example.start = [ pkgs.vimPlugins.vim-nix ];
            };
          };
        }
      );
    };
}
