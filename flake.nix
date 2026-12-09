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
        zigTarget =
          if pkgs.stdenv.hostPlatform.isAarch64 then
            "aarch64-linux-gnu"
          else
            "x86_64-linux-gnu";

        libghosttyVtSrc = pkgs.fetchurl {
          url = "https://release.files.ghostty.org/libghostty-vt/1.0.1/libghostty-vt-1.0.1.tar.gz";
          sha256 = "333dfce97641ef9b536bb9e08907ad86abaaada50e8f7417b70d9284adef37aa";
        };

        libghosttyVtDeps = pkgs.fetchurl {
          url = "https://release.files.ghostty.org/libghostty-vt/1.0.1/libghostty-vt-1.0.1-deps.tar.gz";
          sha256 = "91a4e10960a52bf5bf4b15aa2a2cddaff8a89d6cd903d3055bda4fd17de3356d";
        };

        libghosttyVt = pkgs.stdenv.mkDerivation {
          pname = "libghostty-vt";
          version = "1.0.1";
          dontUnpack = true;
          dontConfigure = true;
          dontFixup = true;

          nativeBuildInputs = [
            pkgs.zig
          ];

          buildPhase = ''
            runHook preBuild
            mkdir -p src deps zig-cache zig-global
            tar -xzf ${libghosttyVtSrc} --strip-components=1 -C src
            tar -xzf ${libghosttyVtDeps} --strip-components=1 -C deps
            export HOME="$TMPDIR"
            export ZIG_GLOBAL_CACHE_DIR="$PWD/zig-global"
            cd src
            ver="$(test -f VERSION && tr -d '\r\n' < VERSION || echo 1.0.1)"
            libver="$(test -f LIB_VERSION && tr -d '\r\n' < LIB_VERSION || echo 1.0.1)"
            zig build \
              -Demit-lib-vt \
              -Doptimize=ReleaseFast \
              -Dsimd=true \
              -Dtarget=${zigTarget} \
              -Dcpu=baseline \
              -Dversion-string="$ver" \
              -Dlib-version-string="$libver" \
              -Demit-xcframework=false \
              -Demit-themes=false \
              --system "$PWD/../deps" \
              --cache-dir "$PWD/../zig-cache" \
              --prefix "$out"
            runHook postBuild
          '';

          installPhase = ''
            runHook preInstall
            test -f "$out/lib/libghostty-vt.a"
            test -f "$out/include/ghostty/vt.h"
            runHook postInstall
          '';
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
          nativeBuildInputs = [
            pkgs.pkg-config
            pkgs.aws-lc
          ];
          buildInputs = [
            pkgs.aws-lc
          ];
          GHOSTTY_VT_LIB_DIR = "${libghosttyVt}/lib";
          GHOSTTY_VT_INCLUDE_DIR = "${libghosttyVt}/include";
          doCheck = false;

          meta = {
            description = "Pure XMonad-Rust keyboard-first file manager and super-application";
            license = pkgs.lib.licenses.asl20;
            mainProgram = "glyphst-files";
            platforms = pkgs.lib.platforms.linux;
          };
        };
      in {
        libghostty-vt = libghosttyVt;
        glyphst-files = glyphstFiles;
        default = glyphstFiles;
      }
    );

    devShells = forAllSystems (
      system: let
        pkgs = nixpkgs.legacyPackages.${system};
        libghosttyVt = self.packages.${system}.libghostty-vt;
      in {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            clang
            clippy
            mold
            pkg-config
            rustc
            rustfmt
            rust-analyzer
            zig
          ];
          GHOSTTY_VT_LIB_DIR = "${libghosttyVt}/lib";
          GHOSTTY_VT_INCLUDE_DIR = "${libghosttyVt}/include";
        };
      }
    );
  };
}
