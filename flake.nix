{
  description = "deslop-please";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay.url = "github:oxalica/rust-overlay";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
      nixpkgs,
      rust-overlay,
      flake-utils,
      ...
    }:
    # nixpkgs 26.11 dropped x86_64-darwin, so list the supported systems
    # explicitly rather than using eachDefaultSystem.
    flake-utils.lib.eachSystem
      [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ]
      (
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ (import rust-overlay) ];
          };
          rustToolchain = pkgs.rust-bin.stable."1.99.0".minimal.override {
            extensions = [
              "clippy"
              "rustfmt"
            ];
          };
          rustPlatform = pkgs.makeRustPlatform {
            cargo = rustToolchain;
            rustc = rustToolchain;
          };
          manifest = (pkgs.lib.importTOML ./Cargo.toml).package;
        in
        {
          # `nix run github:deterministic-machines/deslop-please`
          packages.default = rustPlatform.buildRustPackage {
            pname = manifest.name;
            inherit (manifest) version;
            # What the crate builds from, so a change to the docs or tests
            # builds nothing new.
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./src
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;
            # CI runs the tests; this builds only the binary.
            doCheck = false;
            meta = {
              inherit (manifest) description;
              homepage = manifest.repository;
              license = pkgs.lib.licenses.mit;
              mainProgram = manifest.name;
            };
          };

          devShells.default = pkgs.mkShell {
            packages = [ rustToolchain ];
          };
        }
      );
}
