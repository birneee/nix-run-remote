{
  description = "Shows where it runs: an example for nrr";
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
          default = pkgs.writeShellApplication {
            name = "where";
            runtimeInputs = [ pkgs.coreutils ];
            text = ''echo "$(whoami) on $(uname -n), $(uname -sm)"'';
          };
        }
      );
    };
}
