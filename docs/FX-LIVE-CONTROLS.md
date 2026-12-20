# Live Beat FX and deck filtering

Enabling **MERGE FX** adds its own row in the Beat FX, Color FX and combined
layouts. Choose the target deck before switching the unit on. Both deck
buttons stay disabled through the release and drop. This also applies to
MIDI deck assignments, so the drop cannot stop a newly selected deck. Decks
3 and 4 require the four-deck layout. If you switch to two decks with deck 3
or 4 selected, choose a visible deck before starting another build. The
saved assignment stays in place until you change it.

On the live path, changing TIME blends between the old and new reads for
reverse, Multi Tap and FX+ echoes. A reverse read can start on the next piece
boundary. The reference path keeps its original timing. Silent FX+ lanes can
skip sample processing after their feedback has drained. A muted input alone
is insufficient because a frozen repeat can still be audible.

REVERB fades its input on OFF while the return continues to ring. A separate
render check guards that tail and the transitions at HELIX LEVEL and OFF.
See the [quality measurements](FX-QUALITY-BASELINE.md).

Sampler loop and Groove captures use the slicer's short edge taper and
triangular dither when saving 16-bit WAVs. Groove plays the saved samples
immediately, so a reload keeps the same edges and quantization.

The live Beat FX units use a gentler LEVEL/DEPTH knob, whether it is moved in
the app or by a mapped controller. At halfway, the difference from the dry
signal is blended at 25% of the original amplitude for that knob position;
fully up still gives the original full effect. Echo and Spiral feedback, modulation
feedback (Flanger and Phaser), and Beat FX Filter resonance also scale with
depth. An explicit echo Freeze still keeps its feedback at unity. Effect timing
and the intentional chopping or pitch changes inside effects such as Roll and
Vinyl Brake remain part of the effect.

The common Beat FX mix and live blend ramp over roughly 3.3 ms when a target
changes. The deck's Sound Color **Filter** gives the same gentler response
either side of centre and keeps its existing cutoff and gain ramps. This
doesn't change the authored levels in PAD FX, scene or MERGE FX presets, nor
does it add quantization to Beat FX controller values.

For a hardware check, play a steady track on the original Traktor Kontrol X1
and compare 25%, 50% and full depth. Turn LEVEL/DEPTH and each deck's DRY/WET
filter quickly in both directions, with a dry/FX recording if possible. Check
Echo decay, delay-time changes and the two sides of Filter separately; rhythmic
cuts from a gated effect aren't knob clicks.
