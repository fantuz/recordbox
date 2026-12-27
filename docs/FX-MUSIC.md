# Windows Beat FX on generated and recorded audio

This comparison for [#148](https://github.com/fantuz/recordbox/issues/148) runs
the same three-second passages on the [v0.11.2 source](https://github.com/fantuz/recordbox/tree/b3e64432bfbf11666a582a750172231986478326)
and on the proposed build. Each build uses its own decoder, deck reader,
mixer, effects, REC OUT ring and master limiter. The release uses its
original Performance limiter switch and deck recovery array. The test
adapter supplies a recorder start hook and the common measurement code
in a temporary copy and uses the original release DSP.

CI generates two 44.1 kHz stereo WAV fixtures. The `strings` fixture is
a steady multitone, and `vibe` adds a decaying low-frequency pulse twice
per second. The comparison also checks both signals for a false
phase-recovery candidate. The Windows artifact is named `generated-fx-windows-x64-<commit>`.

## Credits for the audio excerpts

The optional local recording comparison uses the two pinned files listed
below. The script verifies both files by SHA-256 before decoding.
The WAVs are stereo PCM16 excerpts. Each includes source
attenuation and a fixed output setting. Named wet takes include the listed
Recordbox effects. [Fixture provenance](https://github.com/librosa/data/tree/d151e0470d92f6bd3c8822e0f255e4376bdf6184/audio)

| Folder | Recording and credit | Terms | Start in decoded file |
| --- | --- | --- | --- |
| strings | [Hungarian Dance number 5](https://musopen.org/music/43805-hungarian-dance-no-5-in-f-sharp-minor-woo-1-string-orch) by Johannes Brahms, performed by US Army Strings | [Public Domain Mark 1.0](https://creativecommons.org/publicdomain/mark/1.0/) | 6 s |
| vibe | [Vibe Ace](https://incompetech.com/music/royalty-free/index.html?isrc=USUAN1100360) by Kevin MacLeod (incompetech.com), [source recording](https://freemusicarchive.org/music/Kevin_MacLeod/Jazz_Sampler/Vibe_Ace) | [Creative Commons Attribution 4.0](https://creativecommons.org/licenses/by/4.0/) | 16 s |

Keep these credits and the modification notice with any shared takes.

## Read the comparison

1. Open the Windows x64 audio artifact. Pick the same track, tap and
   effect in the release and current folders. Listen to bypass and 25%,
   50% and 75% takes at fixed volume. The effect starts at the beginning
   of each take, after an unsaved 100 ms warm-up. No file is normalized.
2. The **rec** files capture the recording ring. The **output** files
   capture the stereo buffer after the master limiter, before the audio
   driver. Compare each tap to its own bypass. Source gain is 0.25,
   channel trim and fader are unity, master volume is 0.75 and the
   time control is 125 ms. Headphone CUE must match bypass exactly.
3. Each `music.json` covers 900 comparisons. Fifteen single effects
   and Echo plus Reverb run on Deck 1, Deck 2 and Master at 44.1, 48 and
   96 kHz. Echo and the stack also repeat at 48 kHz with 128 instead of
   512 frames. WAVs cover every Master case at native 44.1 kHz.
4. Each `pcm.csv` checks 192 wet takes against bypass via the same
   100 ms comparison as `packaging/compare_fx_levels.py`. A difference
   greater than 0.05 dB from the float measurement fails the check.
   The JSON includes first changed frame and sample peaks.
5. `versions.csv` lists both taps separately. A negative change means
   more attenuation than v0.11.2 on that setting. On the pinned local
   recordings, the first 100 ms and the settled 700–3000 ms interval
   can lose up to an additional 0.5 dB, and bypass peaks must stay within
   0.25 dB. Both fixture sets report the worst individual window separately
   since timing changes can move a transient. The generated inputs check
   routing, alignment and sample levels and report the cross-version changes.

The original report does not identify the exact song or effect. These
checks can reveal a reproducible mixer change and distinguish it from the
deliberate dry fade on SPIRAL DOWN and REVERB DOWN above centre. They
cannot measure the driver, speakers or an individual listener's experience.

## Reproduce a take

The Windows x64 package job runs `python packaging/run_music_fx.py --generated`
on pull requests and on request with the full Windows tests. To run the
recording comparison locally, follow the same build and v0.11.2 source
checkout steps and use `python packaging/run_music_fx.py --audio /path/to/fixtures`
with local copies of the pinned files. [Build workflow](../.github/workflows/build.yml)

To check a generated pair from an artifact, use the bypass and wet paths.

```sh
python packaging/compare_fx_levels.py current/vibe/beat-fx-levels-output-bypass.wav current/vibe/beat-fx-levels-output-Echo-50.wav --window-ms 100
```
