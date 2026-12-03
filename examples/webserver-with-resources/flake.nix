{
  description = "A web server with its files: an example for nrr";
  inputs.nixpkgs.url = "https://channels.nixos.org/nixos-26.05/nixexprs.tar.zst";
  outputs =
    { nixpkgs, ... }:
    {
      packages = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ] (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          # fetched locally, copied to the host with the server
          logo = pkgs.fetchurl {
            url = "https://raw.githubusercontent.com/NixOS/nixos-artwork/9d2cdedd73d64a068214482902adea3d02783ba8/logo/nix-snowflake-colours.svg";
            hash = "sha256-43taHBHoFJbp1GrwSQiVGtprq6pBbWcKquSTTM6RLrI=";
          };
          site = pkgs.linkFarm "site" {
            "index.html" = ./site/index.html;
            "nix-snowflake.svg" = logo;
          };
        in
        {
          default = pkgs.writeShellApplication {
            name = "serve";
            runtimeInputs = [ pkgs.darkhttpd ];
            text = ''exec darkhttpd ${site} --port 8080 "$@"'';
          };
        }
      );
    };
}
