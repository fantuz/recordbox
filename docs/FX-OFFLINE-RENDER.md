# Offline Beat FX signal checks

Run from the repository root:

```sh
RECORDBOX_FX_RENDER_REPORT_DIR="$PWD/reports/fx-render" \
  cargo test --locked --manifest-path app/Cargo.toml --bin recordbox \
  fx_render_signal_matrix -- --test-threads=1
```

The test exercises the production Performance Beat FX rack on Deck 1 with a dry
control, Echo, Reverb Up, Trans and Flanger. It uses synthesized stereo impulse,
440 Hz sine, log sweep and seeded pink noise at 48, 96 and 192 kHz, in 64- and
512-frame blocks. The signal is followed by an equal silent interval to observe
what happens after OFF. The OFF command lands on the same sample for both block
sizes.

The version-1 JSON reports 120 renders and their 60 block comparisons. It
contains peak, RMS, residual RMS relative to dry, post-OFF tail RMS, the
same-channel residual step at OFF and the largest such step anywhere, plus
maximum and RMS differences between block sizes. Amplitudes are normalized;
no timing, real-world loudness or listening grade is inferred from them. Five
short stereo float WAVs at 48 kHz contain the impulse/control pairings. Set an
output directory to write the artifacts; the test runs without exporting by
default.

The regression gates reject nonfinite samples, runaways, missing effect
engagement, a changed dry control, chunk-dependent fixed-time Echo, wrong first
Echo timing or dry gain, missing Echo/Reverb tails, and a sustained Trans tail after an isolated impulse. The remaining continuity and block-difference metrics are diagnostic:
a large step can be the source impulse, not a click, and Reverb Up is not
currently guaranteed sample-identical across block sizes. These tests do not
cover every effect, route or controller. The separate ignored
`performance_fx_callback_latency` test measures the simulated callback on the
machine that runs it; shared runner timings are not used as a release threshold.
