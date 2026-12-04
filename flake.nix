{
  description = "Run flake apps and packages on a remote host";
  inputs = {
    nixpkgs.url = "https://channels.nixos.org/nixos-26.05/nixexprs.tar.zst";
    flake-utils.url = "github:numtide/flake-utils";
  };
  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
    }:
    flake-utils.lib.eachSystem [ "x86_64-linux" "aarch64-linux" ] (
      system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        manifest = (pkgs.lib.importTOML ./Cargo.toml).package;
        # nixpkgs' static nix, embedded in nrr; without references, which only add optional data
        # but make the closure of pkgsStatic.nix 444 MiB
        nix =
          pkgs.runCommand "nix-static-${pkgs.pkgsStatic.nix.version}"
            {
              nativeBuildInputs = [ pkgs.nukeReferences ];
            }
            ''
              install -D -m 555 $(readlink -f ${pkgs.pkgsStatic.nix}/bin/nix) $out/bin/nix
              nuke-refs $out/bin/nix
              # a multi-call binary, `nix-store --serve` is called by that name
              ln -s nix $out/bin/nix-store
            '';
        nixRegistration = "${pkgs.closureInfo { rootPaths = [ nix ]; }}/registration";
        # helper of `--host-setuid`, embedded in nrr; an own crate, rebuilt only when it changes
        host-setuid = pkgs.pkgsStatic.rustPlatform.buildRustPackage {
          pname = "nrr-host-setuid";
          version = manifest.version;
          cargoLock.lockFile = ./host-setuid/Cargo.lock;
          src = pkgs.lib.cleanSource ./host-setuid;
        };
        environment = {
          NRR_NIX = nix;
          NRR_NIX_REGISTRATION = nixRegistration;
          NRR_HOST_SETUID_BINARY = "${host-setuid}/bin/nrr-host-setuid";
        };
        # static, to run on machines without Nix
        nix-run-remote = pkgs.pkgsStatic.rustPlatform.buildRustPackage {
          pname = manifest.name;
          version = manifest.version;
          cargoLock.lockFile = ./Cargo.lock;
          src = pkgs.lib.cleanSource ./.;
          env = environment;
          # the embedded nix's store path is text in the binary, not a dependency
          __structuredAttrs = true;
          unsafeDiscardReferences.out = true;
          postInstall = "ln -s nrr $out/bin/nix-run-remote";
          # fails on store paths other than the embedded programs, they would be dropped dependencies;
          # e…e hashes are from nuke-refs and nix's help texts
          postFixup = ''
            dropped=$(grep -aoE '/nix/store/[0-9a-z]{32}-[^/[:space:]]*' $out/bin/nrr \
              | grep -v '^/nix/store/e\{32\}-' | grep -vF -e ${nix} -e ${host-setuid} || true)
            if [ -n "$dropped" ]; then
              echo "store paths in nrr that are not references:" $dropped >&2
              exit 1
            fi
          '';
          meta = {
            inherit (manifest) description;
            homepage = manifest.repository;
            mainProgram = "nrr";
            license = pkgs.lib.licenses.mit;
          };
        };
      in
      {
        packages.default = nix-run-remote;
        # TODO pin the Alpine packages of the test for aarch64 too
        checks = pkgs.lib.optionalAttrs (system == "x86_64-linux") (
          pkgs.lib.genAttrs [ "nixos-client" "alpine-client" ] (
            name:
            import ./tests/nixos.nix {
              inherit pkgs nix-run-remote;
              client = pkgs.lib.removeSuffix "-client" name;
            }
          )
        );
        # builds for the build platform (glibc); the package is static
        devShells.default = pkgs.mkShell {
          nativeBuildInputs = [
            pkgs.cargo
            pkgs.rustc
            pkgs.clippy
            pkgs.rustfmt
            pkgs.nixfmt
          ];
          env = environment;
        };
      }
    );
}
