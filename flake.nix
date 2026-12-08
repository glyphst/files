{
  description = "glyphst-files — Pure XMonad-Rust keyboard-first file manager & super-app";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = {
    self,
    nixpkgs,
  }: let
    systems = [
      "x86_64-linux"
      "aarch64-linux"
    ];
    forAllSystems = nixpkgs.lib.genAttrs systems;
  in {
    packages = forAllSystems (
      system: let
        pkgs = nixpkgs.legacyPackages.${system};
        workspaceCargo = builtins.fromTOML (builtins.readFile ./Cargo.toml);
        src = pkgs.lib.fileset.toSource {
          root = ./.;
          fileset = pkgs.lib.fileset.unions [
            ./Cargo.toml
            ./Cargo.lock
            ./crates
          ];
        };
        glyphstFiles = pkgs.rustPlatform.buildRustPackage {
          pname = "glyphst-files";
          version = workspaceCargo.workspace.package.version;

          inherit src;
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [
            "-p"
            "glyphst-files"
          ];
          doCheck = false;

          meta = {
            description = "Pure XMonad-Rust keyboard-first file manager and super-application";
            license = pkgs.lib.licenses.asl20;
            mainProgram = "glyphst-files";
            platforms = pkgs.lib.platforms.linux;
          };
        };
      in {
        glyphst-files = glyphstFiles;
        default = glyphstFiles;
      }
    );

    devShells = forAllSystems (
      system: let
        pkgs = nixpkgs.legacyPackages.${system};
      in {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            clang
            clippy
            mold
            rustc
            rustfmt
            rust-analyzer
          ];
        };
      }
    );
  };
}
