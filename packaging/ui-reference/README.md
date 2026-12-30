# MIDI Template menu review

The Linux pull-request gallery opens **Template…** with the in-memory test controller. Its existing artifact upload runs even if the comparison fails. The offscreen egui test separately checks the painted bounds of the menu labels, buttons and default track headers. A narrow track header may elide its label when the full name is available on hover. At every review size, and on a 1280×800 display at 150 % (853×533 points, where the window pans its canvas), it also audits every painted label of the MIDI window, its status lines, the open menu, the trial buttons, the alert and question dialogs and the **Controller setup** page. A visible label fails when it is elided, cut at a side of its clip rectangle, squeezed at both its top and bottom, or overlapping another label of the same layer. Menus and dialogs are separate layers and may cover the window. Text cut only at its top or bottom, or at the edge of the panning canvas, is scrolled partly into view; the mapping table's rows clip user data by design. Bounds within half a point of the clip are sub-pixel. Button, tab and status labels are fitted like JUCE's `drawFittedText`: squashed to as little as 70 % of their size, then elided with the full text on hover.

#314 adds the Korg NTS-3 template between Korg SQ-1 and DJControl Inpulse 300 MK2, so the popup is one row taller. Its [Linux gallery](https://github.com/fantuz/recordbox/actions/runs/52750257298) failed against the earlier crops in 6,042 pixels at 1280×800, 6,043 at 1920×1080 and 13,488 at 150%, all in the new row, the lower popup edge and the resize handle. The CI artifact could not be downloaded from the workspace that made the change. The crops here therefore come from a local capture of the same commit with Mesa 25.2.8 llvmpipe, `RECORDBOX_MIXXX_PROFILES` pointing at `app/src/midi/profiles/mixxx` and `GITHUB_EVENT_NAME=pull_request`. Against the earlier crops it reproduced the gallery's three counts exactly. The next Linux gallery on the reviewed renderer confirms them. The earlier [#280 gallery](https://github.com/fantuz/recordbox/actions/runs/51473071504) added the DJControl Inpulse 300 MK2 row the same way. The region runs from (108, 134) to (1090, 726) in logical points, excluding the right and bottom edges. It includes the controller, popup, table and buttons. The clock, waveforms and library dates fall outside the comparison.

Both 1280×800 and 1920×1080 use the 100% reference. The 1280×800 capture at 150% uses the 150% reference. Identical geometries matched pixel for pixel across both captures in the new gallery. The two 100% sizes differed by at most two levels per color channel. To allow minor rasterization differences, the check fails when four or more pixels differ by more than eight levels in any RGBA channel.

The Linux pull-request gallery starts the packaged app twice at each geometry with separate synthetic MIDI profiles. Both `midi-template` and `midi-template-repeat` must match the reviewed crop independently. The other four views run once per geometry. All 18 full screenshots and logs share the same artifact. In `smoke.json`, look for six passing `reference` fields. Each `crop_rgba_sha256` identifies the decoded pixels, so you can check repeatability without comparing clocks or PNG compression.

Mesa 23.2.1 llvmpipe is the reviewed software OpenGL renderer. A driver change triggers a warning and sets `reviewed_renderer` to false. The same pixel test still runs, including mismatch diagnostics for both captures. Before changing `MIDI_RENDERER` in `packaging/smoke_app.py`, review two galleries from the replacement renderer at every size. A local capture outside PR CI skips comparison unless you set `GITHUB_EVENT_NAME=pull_request` for that command.

| Logical size | Scale | SHA-256 of the cropped PNG file, identical in both captures |
| --- | --- | --- |
| 1280×800 | 100% | `ed447e44fce56a2f5bb92f0dd36105750b1fad449d00ba337b00a0beeffb63e6` |
| 1920×1080 | 100% | `22484d6366712b893c6b6ff27a8bb2953be1c55ce570edc0c1a5977a28784f0a` |
| 1280×800 | 150% | `bd3bc06cf46a76368e2df4543cb7c0b0962a1882d4b5d6eda7ed81a4f439e5b1` |

These hashes are of the PNG files that `review_png` wrote in the local capture described above, not of their pixels: a gallery or capture built with another zlib may compress the same pixels differently and get other file hashes. The comparison uses decoded pixels so PNG compression settings do not affect it; compare `crop_rgba_sha256` in `smoke.json` to check the pixels themselves.

## Reviewing an intentional change

1. Open the `ui-review-linux-x86_64` artifact. For each failing size inspect the full screenshot, `.expected.png`, `.actual.png` and `.diff.png`. Red marks changed pixels.
2. Confirm the popup is open, all template names are readable, the table columns align and the bottom buttons fit. Check both 100% sizes and the 150% capture. A clipped label is a UI defect.
3. For an intended design change, copy the reviewed 1280×800 actual crops to `midi-template-100pct.png` and `midi-template-150pct.png` here. Include the source run and rationale in the pull request. The checker never updates references automatically.
4. Run `python -m unittest discover -s packaging -p test_archives.py -k review -k template` and `cargo test --manifest-path app/Cargo.toml setup_ui_tests`. Confirm the next Linux gallery passes for all three sizes.

## When the gallery artifact cannot be downloaded

As a fallback, capture the same views locally with an unpackaged Linux build (#328). `packaging/capture_ui_review.py` runs the gallery's own loop (`smoke_app.capture_ui_review`) on the executable, inside the gallery's Xvfb screen (`-screen 0 2048x1200x24 -dpi 96`, through `xvfb-run`), with software OpenGL, no inherited `PREPDECK_` settings and `RECORDBOX_MIXXX_PROFILES` set to this checkout's `app/src/midi/profiles/mixxx`. Without those profiles a source build's Template menu silently lists only Recordbox templates. `--compare` sets `GITHUB_EVENT_NAME=pull_request`, which turns the comparison on.

```sh
sudo apt-get install xvfb xauth libgl1-mesa-dri   # Mesa llvmpipe
cargo build --release --locked --manifest-path app/Cargo.toml
python3 packaging/capture_ui_review.py --executable app/target/release/recordbox --output /tmp/ui-review --compare
```

The folder gets the 18 screenshots, their logs and `capture.json`, whose `ui_review` holds the same per-view fields as the gallery's `smoke.json` (`reference`, `crop_rgba_sha256`, `reviewed_renderer`). When a Template menu differs from the reviewed crop the run fails and writes its `.expected.png`, `.actual.png` and `.diff.png`; review those as in the steps above before copying an `.actual.png` crop here. `--current-display` uses an X screen you already started with the same geometry instead of `xvfb-run`.

A local capture is never the reviewed renderer: `reviewed_renderer` stays false outside the Linux x64 CI runner, and a different Mesa can differ by a few levels. #314's capture with Mesa 25.2.8 reproduced the gallery's counts exactly, but that is one observation, not a guarantee. Say in the pull request that the crops came from a local capture, with the Mesa version, and do not merge until the next Linux gallery on the reviewed renderer passes for all three sizes.
