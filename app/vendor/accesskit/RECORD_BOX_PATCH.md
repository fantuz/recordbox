# AccessKit Linux adapters in Recordbox 0.11.13

The Linux build keeps AccessKit and the existing eframe 0.31 API. Two
adapter crates use the upstream AT-SPI and D-Bus migration. The app now
resolves the D-Bus libraries from crates.io, so the normal audit covers
both Recordbox and the accessibility path.

## Source and license

Both adapters come from [AccessKit commit 405d578](https://github.com/AccessKit/accesskit/tree/405d578cdfd8496ee79020d24cfaac8c29a8a48f).
The following SHA-256 digests identify the original crates.io archives.

| Crate | SHA-256 |
| --- | --- |
| [accesskit_unix 0.13.1](https://crates.io/crates/accesskit_unix/0.13.1) | `fcee751cc20d88678c33edaf9c07e8b693cd02819fe89053776f5313492273f5` |
| [accesskit_atspi_common 0.10.1](https://crates.io/crates/accesskit_atspi_common/0.10.1) | `7c5dd55e6e94949498698daf4d48fb5659e824d7abec0d394089656ceaf99d4f` |

The copies retain the sources and READMEs. Recordbox uses the MIT license
option for the AccessKit code. See the accompanying AccessKit, Chromium
and zbus license files for the applicable notices.

## Changes and maintenance

- Apply the Rust source changes from [AccessKit #519](https://github.com/AccessKit/accesskit/commit/4c10b801b6924c7010b83f4eb44c8c350c860cf6)
  and [#521](https://github.com/AccessKit/accesskit/commit/9dfad9796f71563a78bc6a7d5f01b111d80e63e6).
  They update the event, object and bus APIs and the async runtime features.
- Adapt the published manifests for AT-SPI 0.25 and atspi-common 0.9. Set the
  minimum Rust version to 1.87 for the new dependencies. Require the patched
  zbus 5 and zvariant 5 versions listed by
  [RUSTSEC-2026-0740](https://github.com/RustSec/advisory-db/blob/main/crates/zbus/RUSTSEC-2026-0740.md)
  and [RUSTSEC-2026-0741](https://github.com/RustSec/advisory-db/blob/main/crates/zvariant/RUSTSEC-2026-0741.md).
  [RUSTSEC-2026-0752](https://github.com/RustSec/advisory-db/blob/main/crates/zbus/RUSTSEC-2026-0752.md)
  requires zbus 5.19.3 for this adapter and zbus 6.12.0 for Recordbox's own
  Linux D-Bus code. Both series remain enabled.
- Rewire the runtime features of `accesskit_unix`. Upstream's `async-io`
  feature switches `zbus/async-io`, `atspi/async-std` and
  `accesskit_atspi_common` together, and its `tokio` feature switches all three
  to Tokio. Here `zbus` is always built with `async-io` and `atspi` with
  `async-std` (both `default-features = false`), and the local `async-io`
  feature only adds the executor crates. The local `tokio` feature still pulls
  in `tokio` and `tokio-stream` and compiles the `cfg(feature = "tokio")` code,
  but no longer moves `zbus` or `atspi` to Tokio, so it is **inconsistent and
  unsupported**. Recordbox builds the default `async-io` feature only (through
  eframe); do not enable `tokio` without restoring the upstream wiring.
- The zbus 5 path these adapters need still brings `zvariant` 5.15.2,
  `zbus_names` 4.3.5 and `zvariant_derive` 5.15.1, which cargo-audit lists as
  informational *unmaintained* advisories (RUSTSEC-2026-0370, -0371 and -0372;
  raised in the 0.11.13 review, #315). They do not fail the advisory gate and
  are not vulnerabilities; they go away with these overrides.
- Review the two local crates separately when updating dependencies. Remove
  both overrides together when the UI stack accepts the newer adapters.
  Check the lockfile, compile Linux with accessibility enabled, and test a
  screen reader on a desktop with AT-SPI available.
