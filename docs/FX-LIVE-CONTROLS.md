# Live Beat FX and deck filtering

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
