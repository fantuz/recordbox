# zbus 4.4.0 compatibility backport

This MIT-licensed copy comes from the crates.io zbus 4.4.0 archive. Its SHA-256 is `bb97012beadd29e654708a0fdb4c84bc046f537aecfde2c3ee0a9e4b4d48c725` and its source commit is `51ed473184e5edb1993940017004fcb8cc02b6c4`. The original license is included. [Crate](https://crates.io/crates/zbus/4.4.0) · [Source](https://github.com/z-galaxy/zbus/tree/51ed473184e5edb1993940017004fcb8cc02b6c4/zbus)

AccessKit and AT-SPI still use the 4.x API in Recordbox. They get the local backport of the D-Bus header extension behavior covered by RUSTSEC-2026-0724. Direct Recordbox D-Bus calls use the fixed upstream zbus release. [RustSec advisory](https://rustsec.org/advisories/RUSTSEC-2026-0724.html) · [Upstream fix](https://github.com/z-galaxy/zbus/pull/2251)

The 4.x decoder reads each header entry's byte code and complete typed variant in order. It discards unknown codes and keeps the existing type validation for recognized fields. The regression tests cover header extensions followed by recognized fields in either byte order and strict type validation for recognized fields. The only other change makes a pre-existing unit test's expected empty reply explicit for Rust 1.100.

The app lockfile points the 4.x clients at this path. RustSec checks registry packages, and the dependency job tests this local decoder separately. Review the backport and keep its decoder tests green while the local copy is in use. Remove the override once the Linux accessibility graph can use a fixed upstream release.

```sh
cargo test --locked --manifest-path app/vendor/zbus4/Cargo.toml --lib message:: -- --test-threads=1
```
