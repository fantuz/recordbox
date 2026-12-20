# MIDI Template menu review

The Linux pull-request gallery opens **Template…** with the in-memory test controller. Its existing artifact upload runs even if the comparison fails. The offscreen egui test separately checks the painted bounds of the menu labels, buttons and default track headers. A narrow track header may elide its label when the full name is available on hover. At every review size, and on a 1280×800 display at 150 % (853×533 points, where the window pans its canvas), it also audits every painted label of the MIDI window, its status lines, the open menu, the trial buttons, the alert and question dialogs and the **Controller setup** page. A visible label fails when it is elided, cut at a side of its clip rectangle, squeezed at both its top and bottom, or overlapping another label of the same layer. Menus and dialogs are separate layers and may cover the window. Text cut only at its top or bottom, or at the edge of the panning canvas, is scrolled partly into view; the mapping table's rows clip user data by design. Bounds within half a point of the clip are sub-pixel. Button, tab and status labels are fitted like JUCE's `drawFittedText`: squashed to as little as 70 % of their size, then elided with the full text on hover.

These crops come from the [#242 Linux gallery](https://github.com/fantuz/recordbox/actions/runs/50123888353) and were checked against [#241](https://github.com/fantuz/recordbox/actions/runs/50077941223). The region runs from (108, 134) to (1090, 726) in logical points, excluding the right and bottom edges. It includes the controller, popup, table and buttons. The clock, waveforms and library dates fall outside the comparison.

Both 1280×800 and 1920×1080 use the 100% reference. The 1280×800 capture at 150% uses the 150% reference. Identical geometries matched pixel for pixel across both galleries. The two 100% sizes differed by at most two levels per color channel. To allow minor rasterization differences, the check fails when four or more pixels differ by more than eight levels in any RGBA channel.

Pixel comparison runs on the Linux x86-64 pull-request runner with software OpenGL and the exact Mesa 23.2.1 llvmpipe renderer logged in both runs. Other renderers still capture and validate the gallery. A warning and each entry’s `reference` field in `smoke.json` identify a skipped comparison. Before changing `MIDI_RENDERER` in `packaging/smoke_app.py`, review two galleries from the replacement renderer at every size.

| Logical size | Scale | Identical crop SHA-256 in both runs |
| --- | --- | --- |
| 1280×800 | 100% | `d31c080d75a9c83c25e8c544702a47887117c89bdf586046effbba22ca826a7f` |
| 1920×1080 | 100% | `7cd604a5d3034c458a02aae98a9bb5310de507b88558a199d0fd2a3054c1edfb` |
| 1280×800 | 150% | `d7824ba655958f6c1a5656be693501f62f0df21c4cda1846ae783fb17e1c37af` |

These hashes describe the cropped PNGs produced by `review_png` with Python 3.11. The comparison uses decoded pixels so PNG compression settings do not affect it.

## Reviewing an intentional change

1. Open the `ui-review-linux-x86_64` artifact. For each failing size inspect the full screenshot, `.expected.png`, `.actual.png` and `.diff.png`. Red marks changed pixels.
2. Confirm the popup is open, all template names are readable, the table columns align and the bottom buttons fit. Check both 100% sizes and the 150% capture. A clipped label is a UI defect.
3. For an intended design change, copy the reviewed 1280×800 actual crops to `midi-template-100pct.png` and `midi-template-150pct.png` here. Include the source run and rationale in the pull request. The checker never updates references automatically.
4. Run `python -m unittest discover -s packaging -p test_archives.py -k review -k template` and `cargo test --manifest-path app/Cargo.toml setup_ui_tests`. Confirm the next Linux gallery passes for all three sizes.
