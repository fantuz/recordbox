# Licences, contributors and research sources

This guide identifies the origin and scope of the notices shipped with Recordbox.
It does not change anyone's licence, certify a binary as compliant, or grant
rights to third-party files. The source revision in each archive's
`runtime-manifest.json` identifies the source and build recipes for that binary.

## Purpose, independence and interoperability

The maintainers develop and publish this fork as a personal, non-commercial
library-interoperability project, primarily for non-professional use. It is
independent of, and is not affiliated with, sponsored by, or endorsed by
AlphaTheta Corporation or Pioneer DJ. Its purpose is to help users reorganize,
tag, consolidate, clean up and review their own music collections, not to
clone or replace AlphaTheta's licensed products or to confer any rights to
their software or content.

Recordbox and its sibling [Library Workbench](https://github.com/fantuz/rekordbox-migration-helper)
are complementary. Workbench helps inspect libraries and prepare migration or
cleanup decisions; Recordbox helps prepare, import, export and review the
resulting collections and share library data they are entitled to share.
Together they address gaps in the user's workflow,
such as incomplete exports, missing references and playlists a target device
cannot read. They do not promise lossless migration or universal compatibility.
The project records its methods with source references, test fixtures and
stated verification limits where the evidence can be shared.

Third-party product names, trademarks and copyrighted materials remain those
of their respective rights holders. References to those products identify
interoperability targets or credit sources; they do not imply authorisation,
ownership or endorsement. This purpose statement describes the maintainers'
intent. It does not add a non-commercial restriction to the Recordbox source
licence or expand rights granted by any third-party licence.

## Project and distribution

- **Adam Sardo and the original Recordbox contributors** wrote the upstream
  application. Preserve the original copyright and permission notice in
  [the MIT licence](https://github.com/fantuz/recordbox/blob/main/LICENSE).
  The [original project](https://github.com/adamsardo/recordbox) and
  [integration notes](https://github.com/fantuz/recordbox/blob/main/docs/UPSTREAM-INTEGRATION.md)
  identify upstream features and the revisions used. **Massimiliano Fantuzzi**
  maintains this fork and has contributed development, compatibility testing,
  and packaging work; see the [fork's releases](https://github.com/fantuz/recordbox/releases)
  and [contribution history](https://github.com/fantuz/recordbox/graphs/contributors).
  Recordbox uses AI-assisted development; published commits and test results
  indicate what was contributed and verified.
- **Mixxx Development Team and individual mapping authors.** The converted
  profiles are GPL-2.0-or-later per the [pinned Mixxx licence](https://github.com/mixxxdj/mixxx/blob/9021282efb1b125dc7a34a4abea3dd0a08b1bdcc/LICENSE).
  The [profile notice](https://github.com/fantuz/recordbox/blob/main/app/src/midi/profiles/mixxx/NOTICE.md)
  links each original mapping and retains the authors named by upstream.
  Current packages keep these plain CSV files under `controller-profiles/mixxx`
  (under `Contents/Resources` on macOS), alongside their GPL text and attributions,
  rather than compiling the rows into the executable. Recordbox runs without
  those files and uses the same mapping format for users' own CSVs. It neither
  downloads the optional data nor runs scripts from it. The converter and the
  profile sources are available at the source revision recorded in the manifest.
  This separation addresses the embedding problem in
  [issue #111](https://github.com/fantuz/recordbox/issues/111); it is not a
  legal certification for any archive or a change to older binaries.
- **Steinberg Media Technologies GmbH** supplies the ASIO SDK. Current Windows
  x64 builds that link ASIO use Steinberg's
  [GPLv3 option](https://www.steinberg.net/press/2025/obs-collaboration/).
  The executable's ASIO distribution notice, GPLv3 text, SDK source and SDK
  licence are under `runtime-notices/`. The Windows ML/DirectML runtimes and
  other separately supplied files retain their own notices and terms. Windows
  Arm64, macOS, and Linux builds do not link ASIO. ASIO is a Steinberg trademark.
- **LAME contributors and the Rust encoder/binding authors.** The MP3 encoder is
  linked through the locked `mp3lame-encoder` and `mp3lame-sys` crates. Packages
  carry the upstream crate archives, C library notices, licence texts and
  [replacement/rebuild instructions](https://github.com/fantuz/recordbox/blob/main/packaging/lame/README.md)
  under `runtime-notices/LAME/`.
- **Rasmus Andersson and the Inter Project Authors.** The supplied Inter
  4.001 font cuts use the [SIL Open Font License 1.1](https://github.com/rsms/inter/blob/master/LICENSE.txt).
  The supplied notice and full text are `Inter-NOTICE.txt` and `Inter-OFL.txt`.
- **zbus contributors.** The Linux accessibility stack uses MIT-licensed
  compatibility copies of zbus and zbus_xml. The zbus copy retains its
  original notice and backports the upstream handling of D-Bus header
  extensions. The zbus_xml copy uses an updated XML parser dependency.
  [zbus backport](../app/vendor/zbus4/RECORD_BOX_PATCH.md) · [XML parser compatibility](../app/vendor/zbus_xml/RECORD_BOX_PATCH.md)
- Other dependencies and optional runtimes keep their own terms.
  [Cargo.lock](https://github.com/fantuz/recordbox/blob/main/app/Cargo.lock)
  pins Rust dependencies; the archive manifest and `runtime-notices/`
  identify what was packaged. They are evidence for review, not an audit of
  every transitive dependency.

## Models, compatibility research and test fixtures

- **Simon Rouard, Francisco Massa and Alexandre Défossez** published
  [Hybrid Transformers for Music Source Separation](https://arxiv.org/abs/2211.08553).
  Meta's [Demucs code](https://github.com/facebookresearch/demucs/blob/main/LICENSE)
  is MIT. The downloadable checkpoints are a separate matter: Défossez
  [said the weights were not covered by MIT](https://github.com/facebookresearch/demucs/issues/327#issuecomment-1134828611)
  and [described the HTDemucs v4 weights as provided for research](https://github.com/facebookresearch/demucs/issues/508).
  Recordbox's application archives do not include those checkpoints. The
  optional download is from upstream; availability and a verified checksum
  do not grant permission for commercial use or redistribution.
- **AlphaTheta/Pioneer DJ, Hercules, Korg and Novation** publish controller
  specifications used as references. The
  [controller library](https://github.com/fantuz/recordbox/blob/main/docs/CONTROLLER-LIBRARY.md)
  and [controller studies](https://github.com/fantuz/recordbox/tree/main/docs/studies)
  distinguish vendor-message references, separately authored mappings,
  Mixxx conversions, and tests still needing hardware. We credit
  [Pedro Estrela's controller-reference collection](https://github.com/pestrela/ddj)
  where the generated profiles use material collected there. Cite the original
  vendor material when available; a citation does not relicense manuals,
  presets, firmware or trademarks.
- **Deep Symmetry, Dylan Jones, the rekordcrate contributors and other format
  researchers** are credited with their specific formats, tools and fixtures
  in the [README credits](https://github.com/fantuz/recordbox#library-format-credits)
  and the [USB compatibility evidence](https://github.com/fantuz/recordbox/blob/main/docs/USB-COMPATIBILITY.md#what-has-been-checked).
  Those links distinguish a published format description, a test fixture, and
  an independent reader. Product compatibility is not endorsement.
- Tests with a user's exports do not make those files public fixtures.
  Committed MIDI CSV fixtures are synthetic; the supplied exports from the
  #116 review were used privately. Tests that use an installed AlphaTheta
  copy, exported data, or observed behavior do not imply access to vendor
  source code or permission to redistribute vendor binaries. Optional installed
  beat-analysis weights are read locally; they do not ship in Recordbox.

## Before changing what ships

Record the exact source revision, licence, author notice, source or rebuild
instructions, and verification limits for every new redistributed asset.
Do not publish compiled Mixxx profiles under an MIT-only description.
Keep the separate CSV distribution and attribution files described in
[#111](https://github.com/fantuz/recordbox/issues/111). Review any change
to that packaging before making claims about the licence of a binary.
Do not bundle or mirror model weights on the strength of a
source-code licence. Obtain applicable rights for the particular files and
intended use before changing the model distribution policy.

### Standalone prolink companion

Download archives may include the [prolink CLI](https://github.com/usr-ein/prolink)
by usr-ein and contributors, licensed GPL-3.0-only, built from a pinned commit of
[Massimiliano Fantuzzi’s fork](https://github.com/fantuz/prolink). Windows packages keep the offline checker and the wired helper separate. The
companion is a separate executable, never linked to Recordbox or started automatically. It includes
`COPYING`, the exact upstream revision, rebuild instructions and
`prolink-source.tar.gz` with corresponding source and vendored dependencies and notices.

The experimental XDJ-RX3 integration uses protocol observations from
[rbxport](https://github.com/chrisle/rbxport/tree/cbca3116a7c9b08695f6bf2929f2bf0c6cd8cc2e).
Recordbox handles the MIDI activation and the separate prolink process handles networking.
