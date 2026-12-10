class Recordbox < Formula
  desc "Local DJ library, track analysis, set preparation and classic USB export"
  homepage "https://github.com/fantuz/recordbox"
  url "https://github.com/fantuz/recordbox.git",
      tag:      "v0.10.11",
      revision: "ddc86218e60440c6ca7900e5ccbf6305f8bd5561"
  # Do not describe this mixed-licence build as MIT-only.
  # See docs/LICENSING-AND-CREDITS.md and distribution issue #111.

  depends_on "python@3.13" => :build
  depends_on "rustup" => :build
  depends_on :macos

  def install
    packager = buildpath/"packaging/build_archive.py"
    python = Formula["python@3.13"].opt_bin/"python3.13"
    ohai "Checking recordbox packaging tools"
    system python, "-c", <<~PYTHON
      import sys
      sys.path.insert(0, "packaging")
      from build_archive import encode_macos_plist

      encode_macos_plist({"NSHighResolutionCapable": True})
    PYTHON
    system python, packager, "--check-version", "--tag", stable.specs.fetch(:tag)

    ENV["CARGO_HOME"] = buildpath/"cargo-home"
    ENV["RUSTUP_HOME"] = buildpath/"rustup"
    rustup = Formula["rustup"].opt_bin/"rustup"
    toolchain = (buildpath/"rust-toolchain.toml").read[/^channel = "([^"]+)"$/, 1]
    system rustup, "toolchain", "install", toolchain, "--profile", "minimal"
    ohai "Compiling recordbox from source. Use brew install --verbose to see Cargo progress."
    manifest = buildpath/"app/Cargo.toml"
    cargo_args = ["--manifest-path", manifest, "--release", "--locked", "--target-dir", "target"]
    # The release pin can still point to a source archive from before the HID or X1 pilots.
    toml = manifest.read
    features = %w[rmx-hid x1-usb].select { |feature| toml.match?(/^#{feature}\s*=/) }
    cargo_args += ["--features", features.join(",")] unless features.empty?
    system rustup, "run", toolchain, "cargo", "build", *cargo_args

    revision = stable.specs.fetch(:revision)
    arch = Hardware::CPU.arm? ? "arm64" : "x86_64"
    ohai "Packaging the locally built recordbox app"
    system python, packager, "--binary", "target/release/recordbox",
           "--platform", "macos", "--arch", arch,
           "--source-commit", revision, "--output", "dist"

    libexec.install "dist/Recordbox.app"
    app = libexec/"Recordbox.app"
    resources = app/"Contents/Resources"
    # The archive manifest hashes the unsigned binary. Keep it outside the signed bundle.
    pkgshare.install resources/"runtime-manifest.json" => "unsigned-build-manifest.json"
    (resources/"DISTRIBUTION.txt").atomic_write("recordbox #{version}, built locally from #{revision} and signed ad hoc.\n")
    %w[CFBundleName CFBundleDisplayName].each do |key|
      system "/usr/bin/plutil", "-replace", key, "-string", "recordbox", app/"Contents/Info.plist"
    end
    bin.install_symlink app/"Contents/MacOS/recordbox"
  end

  def post_install
    # Homebrew cleans the keg and fixes linked library paths after install.
    app = libexec.realpath/"Recordbox.app"
    system "/usr/bin/codesign", "--force", "--sign", "-", app
    system "/usr/bin/codesign", "--verify", "--deep", "--strict", "--verbose=2", app
  end

  def caveats
    <<~EOS
      To open the locally built app in Finder, use:
        open "#{opt_libexec}/Recordbox.app"
      To start it from the terminal, run recordbox.
    EOS
  end

  test do
    system "/usr/bin/plutil", "-lint", libexec/"Recordbox.app/Contents/Info.plist"
    system "/usr/bin/codesign", "--verify", "--deep", "--strict", libexec/"Recordbox.app"
    assert_match "#{version} · Apple Metal build", shell_output("#{bin}/recordbox --stems-status")
  end
end
