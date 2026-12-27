# Live Beat FX and deck filtering

Enabling **MERGE FX** adds its own row in the Beat FX, Color FX and combined
layouts. Choose the target deck before switching the unit on. Both deck
buttons stay disabled through the release and drop. This also applies to
MIDI deck assignments, so the drop cannot stop a newly selected deck. Decks
3 and 4 require the four-deck layout. If you switch to two decks with deck 3
or 4 selected, choose a visible deck before starting another build. The
saved assignment stays in place until you change it.

By default, changing TIME blends between the old and new reads for reverse,
Multi Tap and FX+ echoes. If TIME changes during a reverse restart, the
new read starts as soon as the gate reopens and enough audio is available.
Turning on **rekordbox parity** cancels queued live taps and restores the
original read gate.

In single mode, BPF, HPF, LPF and CRUSH ECHO smooth each ECHO MIX step over
about a third of a millisecond. A quick turn passes through the intermediate
beat divisions even within one audio buffer. **rekordbox parity** uses the
final MIX step for the whole buffer.

Silent FX+ lanes can skip sample processing after their feedback has drained.
With REV fully off and zero feedback, the reverse echo keeps writing input
history but skips unused reads, including during TIME changes. Pitch Echo
can skip pitch interpolation. Moving or nonzero feedback still needs the
repeats for later.

On the master and sampler, the SPACE and DUB ECHO Color FX tails ring out after COLOR
returns to the centre, even when nothing else keeps the effects running. Master and
sampler PITCH fade between the dry sound and the shifter over 6 ms as COLOR enters or
leaves the centre, instead of switching. The shifter keeps running at the centre so the
fade never brings back old audio. Settled at the centre, the output is exactly dry.

On the decks, master and sampler, SWEEP's two filters move to each 8-bit COLOR step's
coefficients over that step (0.67 ms) instead of jumping, as the deck and master FILTER
already did, and the sampler's FILTER now does the same
([#173](https://github.com/fantuz/recordbox/issues/173)). A change of side (COLOR passing
the centre) still clears the filters and starts the new side at its own values. PAD FX and
the reference renders keep rekordbox's steps. Color FX NOISE stays one noise signal on both
channels.

On the live path the echoes and reverbs ring out after OFF: Delay, Echo, Low Cut Echo,
Ping Pong, Pitch Echo, Multi Tap, SPIRAL, REVERB, UP ECHO, DOWN ECHO, the FX+ echoes (BPF,
HPF, LPF and CRUSH ECHO), REVERB UP, REVERB DOWN and HELIX. The send into the effect eases
out over 3.3 ms and the dry sound returns to its full level. The time to decay by 60 dB
sets the usual tail limit. Echoes use their feedback (UP and DOWN ECHO 0.85 a repeat,
the FX+ echoes 0.75 a beat), reverbs use the slowest comb's decay time, and HELIX uses
its loop, which falls to 0.7 a pass. A ring-out lasts at most 32 s. A tail still
sounding then (an echo at FEEDBACK 1.0, a long REVERB UP) fades
out over 80 ms instead of being cut. UP ECHO's repeats rise in pitch each time, so its
ring-out ends the same way once they are four octaves up, before they fold past Nyquist.

Once the send reaches zero, a quiet tail can finish early through the usual
bypass ramp. A never-fed REVERB can do this immediately. After any input,
even during the closing ramp, REVERB, REVERB UP and REVERB DOWN wait through
startup standby plus a full overwrite of all seven delay lines. Forward ECHO,
LOW CUT ECHO and PING PONG wait at least two trips around the longer delay.
Reversing, freezing or retiming an echo suspends this shortcut.

The test uses consecutive 10 ms windows below −90 dBFS RMS, with an extra
window beyond the wait and no peak at or above −84 dBFS. Each frame counts
the largest magnitude across both wet channels before LEVEL and the
unfiltered echo or internal reverb writes. This keeps a muted repeat or
cancelling reflections from looking like silence. Dry music can keep playing
while the return drains. Other effects keep their timed tails.

Turning the effect on again during a tail, or assigning the deck again after a bypass kept
it ringing, resumes the effect where it is instead of starting it over; a tail the rack
could not run for longer than it would have rung (Performance mode off, a RELEASE FX held)
is dropped instead, so no old audio comes back. Choosing another effect while one still
sounds fades the old one out over 50 ms before the new one starts. VINYL BRAKE keeps its
braked sound while OFF fades it out. ENIGMA JET's resonant taps bend softly above -2 dBFS,
so its resonance at a high FEEDBACK no longer builds past full scale on its own; loud input
can still take the output past full scale. A held tone in step with an ECHO or PING PONG
delay at a high FEEDBACK can also build past full scale at the effect's output, since the
decay no longer follows LEVEL (#180): at FEEDBACK 0.8 and LEVEL 0.85, a -12 dBFS tone
repeating in phase every beat peaks at +3.4 dBFS after 8 s. That build-up is kept, as
decided for #258; the master, headphone and recorder limiters catch it and the limited
output stays at full scale (0.0 dBFS, no sample over). A render check holds both figures. These hold with rekordbox parity on or off. Separate render checks guard the tails,
the transitions at HELIX LEVEL and OFF, at the end of a bypass, at OFF and when another
effect is chosen. See the [quality measurements](FX-QUALITY-BASELINE.md).

Looping sampler pads smooth the join from the last rendered stereo frames
into the start of the next pass. The overlap lasts about 4.17 ms, capped
at one quarter of a cycle in output frames. Loops shorter than four output
frames retain their exact phase without an overlap. SYNC and Master Tempo
keep their original timing. A retrigger or bank switch starts with fresh
history. One-shots still taper over their last 3 ms and stop at the original
cutoff. The master and headphone sends share the same join. The separate
MIX POINT LINK SILENT gate still takes effect immediately.

Sampler loop and Groove captures use the slicer's short edge taper and
triangular dither when saving 16-bit WAVs. Groove plays the saved samples
immediately, so a reload keeps the same edges and quantization.

The live Beat FX units use a gentler LEVEL/DEPTH knob, whether it is moved in
the app or by a mapped controller. At halfway, the difference from the dry
signal is blended at 25% of the original amplitude for that knob position;
fully up gives the original full effect times the **Beat FX intensity limit**
(Preferences → Controller → Effect: 25, 50, 75 or 100%). New settings start at
25%, which meets [#107](https://github.com/fantuz/recordbox/issues/107)'s "about
20–25% of today's scale at most"; 25% is the only choice in that range. Saved
settings keep their limit, and settings saved before the limit existed keep 100%,
the response they had. Spiral feedback, modulation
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

## Live pitch and rack handoff in 0.11.10

PITCH and ROBOT now take a live change over 3 ms of read-head movement.
The forward and reverse pitch echo shifters use the same glide. A head
splice can pause the glide. Sending the same target each audio period
does not restart it. The parity setting keeps the reference step limit.
Color PITCH keeps its last pitch until the wet fade reaches zero. Both
7-bit center codes rearm the next gesture at unity with a warm delay.

The live pitch echo drain budgets 30 ms of shifter delay and a 3 ms
crossfade per pass in addition to the tap time, within the existing
ring-out cap. The zero-feedback test sends a stereo impulse immediately
before OFF, unassign and rack disable. It compares each return with the
same impulse played with the effect left on at 44.1, 48, 96 and 192 kHz.
A matching software render does not establish how another vendor handles OFF.

FX tempo and MERGE FX playback now share a callback reading for the
current decode. During contention the UI reuses a reading only while
that decode remains loaded. A replacement for a different sample rate
is provisional until audio accepts it. Returning to the original rate
before then preserves the sounding rack. A failed third-rate allocation
also falls back to the sounding rack and discards old button presses.

## Sound choices (#180)

Preferences → Controller → Effect → **Beat FX sound** has two switches for the live
Beat FX units (FX1 and FX2), both off by default:

- **LEVEL also shortens echo repeats** (`LiveSound::echo_decay_follows_level`): off follows
  rekordbox, where Echo, Ping Pong, Low Cut Echo and the pitch echoes take LEVEL as their
  dry/wet amount only. On restores the earlier recordbox law (feedback × LEVEL²).
- **rekordbox parity** (`LiveSound::rekordbox_parity`): off keeps recordbox's improved
  transitions; on reproduces rekordbox's own numbers where recordbox has improved on
  them. Cut tails, clipping and crashes stay fixed either way, and so do clicks, except
  the ones listed below that are rekordbox's own behaviour (such as the reverbs' glides,
  FILTER's and PHASER's start and GATE COMP's gate opening).

What rekordbox parity switches today:

- Delay-time changes (#162). Off: Delay, Echo, Low Cut Echo, Ping Pong, the pitch echoes,
  the reverse cores, Multi Tap and the FX+ echoes crossfade the old and new reads. On: they
  close the read gate, jump and reopen it, as rekordbox's `DelayModule` does (and as the
  reference path for PAD FX, scene presets and MERGE FX always does).

- BACK SPIN (RELEASE FX). Off: fractional reads, averaged at high speed so the fast
  spin does not alias. On: whole-frame reads, as rekordbox's BackSpinCore does.

- HELIX. Shortening TIME speeds up the recorded loop. The default live path
  averages nearby samples to reduce high frequencies folding back into the
  sound. This can soften the top end. Normal and slower reads stay unchanged.
  Enable **rekordbox parity** for the original linear reads at every speed.
  A preference change during a fast read fades over about 3.3 ms. See the
  [speed and tone checks](FX-QUALITY-BASELINE.md#helix-at-higher-speeds).

- REVERB, REVERB UP and REVERB DOWN on the live path. Off: the line reads interpolate at
  every rate, each frame reads a gliding delay where that frame's delay puts it, and the
  input gain eases over about 3.3 ms, so a ROOM SIZE turn or an FX+ reverb LEVEL move no
  longer clicks when its glide ends ([#173](https://github.com/fantuz/recordbox/issues/173)).
  On: as rekordbox does, whole-frame reads at 44.1 and 48 kHz while the delays glide (other
  rates interpolate either way), gliding delays read by intervals, which fall a frame
  behind at each call's end and jump back when the glide ends, and an input gain that steps
  with each ROOM SIZE or LEVEL step.

- FILTER and PHASER when they start on the live path: a new ON, another effect chosen, or
  the end of a bypass, which makes them again once their sound is over. Off: the effect
  starts at its sweep's place, period and range at once, its output gate stays open and
  the mix fades it in (#173). On: rekordbox's start, where the gate shuts for the turn-on's
  restart and opens again, and PHASER's range glides up from 100 Hz over 50 ms in a step at
  each audio buffer. At a high FEEDBACK that start stands out about 7 dB above PHASER's own
  sound at the end of a bypass, and FILTER's gate dip about 3 dB.

- SPIRAL, SPIRAL UP and SPIRAL DOWN on the live path. Off: the loop limit is a soft knee,
  the identity up to 80 % of the limit and then a smooth bend towards it, which spares the
  repeats most of the clip's harmonics. On: rekordbox's hard clip at the limit.

- ENIGMA JET's turn-on on the live path. Off: the jet fades in over about 300 ms (its wet
  and dry gains move 30 times slower until they are within 0.01 of their targets, at most
  0.75 s). On: rekordbox's fade of a
  few milliseconds, which at a high FEEDBACK can swell about 8 dB above the dry sound
  within 5 ms where the sweep starts on a resonance, then settle.

- GATE COMP on decks, master and sampler. The default dry path follows the
  phase of the 284 Hz band split to reduce cancellation when mixed with the
  processed bands, and a band's gate opens over about 0.67 ms (the
  compressor's own threshold smoothing time), where rekordbox opens it on one
  sample (#173). The compressor keeps rekordbox's instant attack: easing it let
  the start of each new peak through at the make-up gain. Parity selects the
  original direct dry signal and rekordbox's one-sample gate opening.
  Switching glides between the two paths, and the resting centre stays dry.

The deck's PITCH Sound Color FX keeps its click-free engage and now covers the
rekordbox range: PARAM's left half sets 2 to 12 semitones, its right half 12 to 24, and
COLOR's ends reach the whole range. Its reads use four-point (third-order Lagrange)
interpolation. Its two read heads are crossfaded but not phase-aligned at their splices,
so the pitch of a steady tone can drift a little: within 1 % up to an octave either way,
and within 3.5 % beyond (measured: -3.0 % at -24 semitones, +0.7 % at +24). The tests hold
it to those bounds. Master and sampler PITCH clear their shifter after an idle spell and
fade in only once it holds fresh audio, so nothing from before the spell is replayed.

### Active Censor monitoring

With ACT. CENSR enabled, the channel meter and pre-fader headphone CUE
now follow the processed region. This keeps the DJ's monitor consistent
with direct deck output. To audition the original passage, turn ACT. CENSR
off before monitoring it. A censor region uses the whole deck even if
some parts normally bypass Beat FX. Ordinary part routing resumes when
the censor is disabled. The test uses a vocal entering during REV ROLL
and checks both suppression and the return to normal playback. This is
Recordbox's monitoring policy.

During reverse playback, including slip reverse, the censor releases over
about 3.33 ms and passes the original sound. Reversed audio never enters
the forward repeat history. If forward playback resumes inside a region
with no history, REV ROLL and ECHO use silence for the missing repeat.
The [comparison procedure](CENSOR-COMPARISON.md) distinguishes these
documented deck behaviors from the separate question of AlphaTheta's
CUE and meter routing.
