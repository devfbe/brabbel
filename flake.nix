{
  description = "brabbel - a Mumble client for the Linux desktop";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachSystem [ "x86_64-linux" "aarch64-linux" ] (system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        nativeBuildInputs = with pkgs; [
          pkg-config
          rustPlatform.bindgenHook
          cmake # bundled libopus
          wrapGAppsHook4
          desktop-file-utils
        ];
        buildInputs = with pkgs; [
          gtk4
          libadwaita
          pipewire
          adwaita-icon-theme
        ];
      in
      {
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "brabbel";
          version = "0.2.1";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
          inherit nativeBuildInputs buildInputs;
          postInstall = ''
            install -Dm644 data/io.github.devfbe.Brabbel.desktop -t $out/share/applications
            install -Dm644 data/io.github.devfbe.Brabbel.metainfo.xml -t $out/share/metainfo
            cp -r data/icons $out/share/icons
            desktop-file-validate $out/share/applications/*.desktop
          '';
          meta = {
            description = "Mumble client for the Linux desktop";
            homepage = "https://github.com/devfbe/brabbel";
            license = pkgs.lib.licenses.mit;
            platforms = pkgs.lib.platforms.linux;
            mainProgram = "brabbel";
          };
        };

        devShells.default = pkgs.mkShell {
          inherit buildInputs;
          nativeBuildInputs = nativeBuildInputs ++ (with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            rust-analyzer
            murmur # integration tests
            sqlite # seeds the test server's database
          ]);
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
        };
      });
}
