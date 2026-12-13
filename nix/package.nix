{ lib
, rustPlatform
, makeWrapper
, fzf
, xclip
, wl-clipboard
}:

let
  pname = "kpass";
  version = "0.5.0";
in
rustPlatform.buildRustPackage {
  inherit pname version;

  src = lib.cleanSourceWith {
    src = lib.cleanSource ./..;
    filter = path: _type:
      let base = baseNameOf (toString path); in
      !(builtins.elem base [ "target" "dist" ".direnv" ]);
  };

  cargoLock.lockFile = ../Cargo.lock;

  # Baked into `kpass --version` via option_env! at compile time.
  KPASS_VERSION = "v${version}";

  nativeBuildInputs = [ makeWrapper ];

  postInstall = ''
    wrapProgram $out/bin/kpass \
      --prefix PATH : ${lib.makeBinPath [ fzf xclip wl-clipboard ]}

    mkdir -p $out/share/bash-completion/completions
    $out/bin/kpass completion bash > $out/share/bash-completion/completions/kpass

    mkdir -p $out/share/zsh/site-functions
    $out/bin/kpass completion zsh > $out/share/zsh/site-functions/_kpass

    mkdir -p $out/share/fish/vendor_completions.d
    $out/bin/kpass completion fish > $out/share/fish/vendor_completions.d/kpass.fish
  '';

  meta = {
    description = "Another CLI for KeePass";
    homepage = "https://github.com/irasikhin/kpass";
    license = lib.licenses.mit;
    mainProgram = "kpass";
    platforms = lib.platforms.unix;
  };
}
