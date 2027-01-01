{
  # Short flake description, shown by `nix flake show` and `nix flake metadata`
  description = "rusk — a cross-platform terminal task/prompt manager with a minimalist interface";

  # inputs — external dependencies of the flake.
  # Nix fetches them and pins exact revisions in flake.lock,
  # so the build is reproducible: everyone gets the same nixpkgs.
  inputs = {
    # nixpkgs-unstable: rusk needs rustc >= 1.89 (edition 2024, let-chains,
    # File::try_lock; `rust-version` in Cargo.toml)
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
  };

  # outputs — a function that builds everything the flake provides from inputs:
  # packages, dev environments, apps, etc.
  outputs =
    { self, nixpkgs }:
    let
      # Systems we declare outputs for
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];

      # Helper: applies f to every system and collects an attribute set
      # of the form { x86_64-linux = ...; aarch64-linux = ...; ... }
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      # `nix build` / `nix profile install` take packages from here
      packages = forAllSystems (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "rusk";
          # Read the version straight from Cargo.toml to avoid duplicating it by hand
          version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;

          # Sources are the flake repository itself.
          # cleanSource drops junk like target/ and .git,
          # so changes there do not trigger a rebuild
          src = pkgs.lib.cleanSource ./.;

          # Use Cargo.lock instead of a vendored dependencies hash:
          # Nix fetches all crates at the versions pinned there
          cargoLock.lockFile = ./Cargo.lock;

          # installManPage and installShellCompletion place the manual page and
          # the prebuilt completion files into the right locations inside $out
          nativeBuildInputs = [ pkgs.installShellFiles ];

          # Tools the test suite shells out to, none of them in the build sandbox
          # by default: git for the git backend, curl for http:// database
          # locations, and bashInteractive for the completion table test, which
          # drives rusk.bash through `complete`/`compgen` - builtins that
          # stdenv's bash is built without
          nativeCheckInputs = [
            pkgs.git
            pkgs.curl
            pkgs.bashInteractive
          ];

          # postInstall runs after `cargo install`:
          # ship the manual page and the completions next to the binary
          postInstall = ''
            installManPage man/rusk.1
            installShellCompletion \
              --bash completions/rusk.bash \
              --zsh completions/rusk.zsh \
              --fish completions/rusk.fish
          '';

          meta = {
            description = "A cross-platform terminal task/prompt manager with a minimalist interface";
            homepage = "https://github.com/tagirov/rusk";
            license = pkgs.lib.licenses.gpl3Only;
            mainProgram = "rusk"; # what `nix run` executes
          };
        };
      });

      # `nix develop` — dev environment with the toolchain for working on the project
      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            rust-analyzer
          ];
        };
      });
    };
}
