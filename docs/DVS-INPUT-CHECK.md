# Check a DVS input recording

DVS (Digital Vinyl System) uses a **stereo audio signal** from special control
vinyl or a control CD. Connector presence, a MIDI profile, audio output, and a
clean input recording are four separate things. The Recordbox check examines
an existing file: it opens no audio devices, doesn't decode a timecode format,
and cannot move a deck or verify latency, scratching, or DVS certification.

1. Play one side of known control vinyl or a control CD steadily, without
   scratching, pitch modulation, music mixed in, or input effects. Use the
   correct input for the source: **line level** for a CDJ playing a control CD
   (including a CDJ-1000 used that way), and a phono preamp or a turntable's
   switchable line output for phono-level vinyl. Follow the deck/interface
   instructions. Do not monitor or send the control tone to Master; keep the
   PA quiet when finding the routed stereo input pair in the OS/driver.
2. In an audio recorder choose the direct stereo input pair, not the mixer
   master, loopback, or virtual mono microphone. Record about three seconds
   and save as **uncompressed stereo 16-bit PCM WAV** (44.1/48 kHz is sufficient).
   The check reads at most the first five seconds and needs at least 0.5 s.
3. In Recordbox Performance mode, open **Preferences → DVS → Check DVS
   recording…** and choose the WAV. Or, from a terminal:

   ```sh
   recordbox --dvs-check path/to/input.wav
   ```

The report shows each channel's measured RMS, peak, DC offset, number of
digital-rail hits and rising crossings per second. The stereo test looks for
a coherent quadrature-like tone: not quiet, not duplicated/inverted mono,
similar crossing rates, low cross-correlation, and consistent rotation on
a stereo X/Y plot. Noise, speed changes during the sample, distortion and
non-sinusoidal formats can make the signal inconclusive. Even a perfect
synthetic tone can look like a usable stereo signal without being timecode.

- **Silent/quiet or mono:** check the selected driver, input pair, both RCA
  leads, and line/phono selection. Do not connect a speaker output to a line
  input.
- **Level difference, DC or clipping:** check the gain and routing. Passing
  this check does not establish absolute position or compatibility.
- **DVS in another app:** AlphaTheta's documented DVS capability for
  [DJM-750MK2](https://www.pioneerdj.com/en/product/dj-mixers/djm-750mk2/)
  applies to its rekordbox workflow. The original
  [DJM-750](https://www.pioneerdj.com/en/support/software/archive/djm-750/)
  has a distinct driver and firmware history. No Recordbox mixer/OS input
  pair has been physically qualified by this check.

[Mixxx's vinyl control manual](https://manual.mixxx.org/2.5/en_gb/chapters/vinyl_control)
is a reference for cabling, signal-quality checks and the differences between
relative and absolute operation. The separate [xwax project](https://github.com/xwax/xwax)
contains a GPLv3 timecode decoder; this check uses no xwax/Mixxx implementation
or definitions and ships no control media. See [#147](https://github.com/fantuz/recordbox/issues/147)
for remaining live support, including loss-of-signal behavior and physical testing.
