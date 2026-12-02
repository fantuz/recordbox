class Recordbox < Formula
  desc "Local DJ library, track analysis, set preparation and classic USB export"
  homepage "https://github.com/fantuz/recordbox"
  url "https://github.com/fantuz/recordbox.git",
      tag:      "v0.9.15",
      revision: "351468d69dcccfc1bd17f3996378d7932972b16e"
  license "MIT"

  depends_on "python@3.13" => :build
  depends_on "rustup" => :build
  depends_on :macos

  def install
    packager = buildpath/"packaging/build_archive.py"
    python = Formula["python@3.13"].opt_bin/"python3.13"
    ohai "Checking recordbox packaging tools"
    if packager.read.include?("import plistlib\n")
      # The tagged packager only writes a plist. Use the native writer so a
      # Homebrew Python bottle with an incompatible system Expat can still run it.
      plist_writer = <<~PYTHON
        def encode_macos_plist(values):
            return subprocess.run(
                ["/usr/bin/plutil", "-convert", "xml1", "-o", "-", "-"],
                input=json.dumps(values).encode("utf-8"), stdout=subprocess.PIPE, check=True,
            ).stdout
      PYTHON
      inreplace packager do |source|
        source.sub!(/^import plistlib\n/, "")
        source.sub!("class PackageError(ValueError):", "#{plist_writer}\n\nclass PackageError(ValueError):")
        source.sub!("plistlib.dumps(plist)", "encode_macos_plist(plist)")
      end
    end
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
    system rustup, "run", toolchain, "cargo", "build", "--manifest-path", "app/Cargo.toml",
           "--release", "--locked", "--target-dir", "target"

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
