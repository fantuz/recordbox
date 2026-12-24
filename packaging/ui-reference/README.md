# MIDI Template menu review

The Linux pull-request gallery opens **Template…** with the in-memory test controller. Its existing artifact upload runs even if the comparison fails. The offscreen egui test separately checks the painted bounds of the menu labels, buttons and default track headers. A narrow track header may elide its label when the full name is available on hover. At every review size, and on a 1280×800 display at 150 % (853×533 points, where the window pans its canvas), it also audits every painted label of the MIDI window, its status lines, the open menu, the trial buttons, the alert and question dialogs and the **Controller setup** page. A visible label fails when it is elided, cut at a side of its clip rectangle, squeezed at both its top and bottom, or overlapping another label of the same layer. Menus and dialogs are separate layers and may cover the window. Text cut only at its top or bottom, or at the edge of the panning canvas, is scrolled partly into view; the mapping table's rows clip user data by design. Bounds within half a point of the clip are sub-pixel. Button, tab and status labels are fitted like JUCE's `drawFittedText`: squashed to as little as 70 % of their size, then elided with the full text on hover.

The [#280 Linux gallery](https://github.com/fantuz/recordbox/actions/runs/51473071504) adds the manually selected DJControl Inpulse 300 MK2 template. Compared with [#242](https://github.com/fantuz/recordbox/actions/runs/50123888353), only the new row, lower popup edge and resize handle changed beyond the existing tolerance. The region runs from (108, 134) to (1090, 726) in logical points, excluding the right and bottom edges. It includes the controller, popup, table and buttons. The clock, waveforms and library dates fall outside the comparison.

Both 1280×800 and 1920×1080 use the 100% reference. The 1280×800 capture at 150% uses the 150% reference. Identical geometries matched pixel for pixel across both captures in the new gallery. The two 100% sizes differed by at most two levels per color channel. To allow minor rasterization differences, the check fails when four or more pixels differ by more than eight levels in any RGBA channel.

The Linux pull-request gallery starts the packaged app twice at each geometry with separate synthetic MIDI profiles. Both `midi-template` and `midi-template-repeat` must match the reviewed crop independently. The other four views run once per geometry. All 18 full screenshots and logs share the same artifact. In `smoke.json`, look for six passing `reference` fields. Each `crop_rgba_sha256` identifies the decoded pixels, so you can check repeatability without comparing clocks or PNG compression.

Mesa 23.2.1 llvmpipe is the reviewed software OpenGL renderer. A driver change triggers a warning and sets `reviewed_renderer` to false. The same pixel test still runs, including mismatch diagnostics for both captures. Before changing `MIDI_RENDERER` in `packaging/smoke_app.py`, review two galleries from the replacement renderer at every size. A local capture outside PR CI skips comparison unless you set `GITHUB_EVENT_NAME=pull_request` for that command.

| Logical size | Scale | Identical crop SHA-256 in both captures |
| --- | --- | --- |
| 1280×800 | 100% | `e6b8c13f5d9029992d6f5cd8c8b4cbf1d90b388b3d6c5b8a6ee038befe793672` |
| 1920×1080 | 100% | `5a1063465c14d5ecebca5de5485ec60f50ef6216b5f2eac70b03caa8987fc01d` |
| 1280×800 | 150% | `623d8ec589be6752d6c563a954ca79e100e70ee0dc23dc31a6335cf8ec2acf14` |

These hashes describe the cropped PNGs produced by `review_png` in the Linux gallery. The comparison uses decoded pixels so PNG compression settings do not affect it.

## Reviewing an intentional change

1. Open the `ui-review-linux-x86_64` artifact. For each failing size inspect the full screenshot, `.expected.png`, `.actual.png` and `.diff.png`. Red marks changed pixels.
2. Confirm the popup is open, all template names are readable, the table columns align and the bottom buttons fit. Check both 100% sizes and the 150% capture. A clipped label is a UI defect.
3. For an intended design change, copy the reviewed 1280×800 actual crops to `midi-template-100pct.png` and `midi-template-150pct.png` here. Include the source run and rationale in the pull request. The checker never updates references automatically.
4. Run `python -m unittest discover -s packaging -p test_archives.py -k review -k template` and `cargo test --manifest-path app/Cargo.toml setup_ui_tests`. Confirm the next Linux gallery passes for all three sizes.
