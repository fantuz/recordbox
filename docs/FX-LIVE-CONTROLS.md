# Live Beat FX and deck filtering

Enabling **MERGE FX** adds its own row in the Beat FX, Color FX and combined
layouts. Choose the target deck before switching the unit on. Both deck
buttons are disabled while the unit is active. Decks 3 and 4 require the
four-deck layout.

On the live path, changing TIME blends between the old and new reads for
reverse, Multi Tap and FX+ echoes. A reverse read can start on the next piece
boundary. The reference path keeps its original timing. Silent FX+ lanes can
skip sample processing after their feedback has drained. A muted input alone
is insufficient because a frozen repeat can still be audible.

On the master and sampler, the SPACE and DUB ECHO Color FX tails ring out after COLOR
returns to the centre, even when nothing else keeps the effects running. Master and
sampler PITCH fade between the dry sound and the shifter over 6 ms as COLOR enters or
leaves the centre, instead of switching. The shifter keeps running at the centre so the
fade never brings back old audio. Settled at the centre, the output is exactly dry.

REVERB fades its input on OFF while the return continues to ring. A separate
render check guards that tail and the transitions at HELIX LEVEL and OFF.
See the [quality measurements](FX-QUALITY-BASELINE.md).

Sampler loop and Groove captures use the slicer's short edge taper and
triangular dither when saving 16-bit WAVs. Groove plays the saved samples
immediately, so a reload keeps the same edges and quantization.

The live Beat FX units use a gentler LEVEL/DEPTH knob, whether it is moved in
the app or by a mapped controller. At halfway, the difference from the dry
signal is blended at 25% of the original amplitude for that knob position;
fully up still gives the original full effect. Spiral feedback, modulation
feedback (Flanger and Phaser), and Beat FX Filter resonance also scale with
depth. Echo-family LEVEL is the dry/wet amount only, as in rekordbox, so the repeats
keep their decay at any LEVEL; **LEVEL also shortens echo repeats** in Preferences →
Controller → Effect → Beat FX sound restores the earlier response, where feedback
also scaled with depth. An explicit echo Freeze still keeps its feedback at unity. Effect timing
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

## Sound choices (#180)

Preferences → Controller → Effect → **Beat FX sound** has two switches for the live
Beat FX units (FX1 and FX2), both off by default:

- **LEVEL also shortens echo repeats** (`LiveSound::echo_decay_follows_level`): off follows
  rekordbox, where Echo, Ping Pong, Low Cut Echo and the pitch echoes take LEVEL as their
  dry/wet amount only. On restores the earlier recordbox law (feedback × LEVEL²).
- **rekordbox parity** (`LiveSound::rekordbox_parity`): off keeps recordbox's improved
  transitions; on reproduces rekordbox's own numbers where recordbox has improved on
  them. Clicks, cut tails, clipping and crashes stay fixed either way.

What rekordbox parity switches today:

- Delay-time changes (#162). Off: Delay, Echo, Low Cut Echo, Ping Pong, the pitch echoes,
  the reverse cores, Multi Tap and the FX+ echoes crossfade the old and new reads. On: they
  close the read gate, jump and reopen it, as rekordbox's `DelayModule` does (and as the
  reference path for PAD FX, scene presets and MERGE FX always does).

- BACK SPIN (RELEASE FX). Off: fractional reads, averaged at high speed so the fast
  spin does not alias. On: whole-frame reads, as rekordbox's BackSpinCore does.

- REVERB, REVERB UP and REVERB DOWN on the live path. Off: the line reads interpolate at
  every rate. On: whole-frame reads at 44.1 and 48 kHz while the delays glide, as rekordbox
  does (other rates interpolate either way).

- SPIRAL, SPIRAL UP and SPIRAL DOWN on the live path. Off: the loop limit is a soft knee,
  the identity up to 80 % of the limit and then a smooth bend towards it, which spares the
  repeats most of the clip's harmonics. On: rekordbox's hard clip at the limit.

Prepared behind the same switch but not implemented yet, so both settings currently
sound alike: an all-pass dry path for GATE COMP.

The deck's PITCH Sound Color FX keeps its click-free engage and now covers the
rekordbox range: PARAM's left half sets 2 to 12 semitones, its right half 12 to 24, and
COLOR's ends reach the whole range. Its reads use four-point (third-order Lagrange)
interpolation. Its two read heads are crossfaded but not phase-aligned at their splices,
so the pitch of a steady tone can drift a little: within 1 % up to an octave either way,
and within 3.5 % beyond (measured: -3.0 % at -24 semitones, +0.7 % at +24). The tests hold
it to those bounds. Master and sampler PITCH clear their shifter after an idle spell and
fade in only once it holds fresh audio, so nothing from before the spell is replayed.
