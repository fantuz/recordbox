# Korg NTS-3 kaoss pad kit Beat FX template

Use the NTS-3's Total FX pad as a touch control for Recordbox's Beat FX 1.
It sends MIDI control changes over USB-C; audio still comes from the Recordbox
audio device. This template never applies by port name or replaces a saved map.

1. Connect the NTS-3 directly by USB. Leave its MIDI channel at **1**.
2. The NTS-3 is itself an effect processor: its pad also changes its own
   audio. Keep it out of the audio chain, or turn its **input mute** on
   (it sends CC 15 when you do).
3. In Recordbox **Performance**, choose an effect in Beat FX 1 and switch
   Beat FX 1 **on**. On the NTS-3 input in the **MIDI** window, choose
   **Template… → Korg NTS-3 · Recordbox**. If the system lists more than one
   port, `recordbox --midi-ports` and `recordbox --midi-probe "<input>" 10`
   can identify the one that sends the pad (close the app before probing).
4. Touch the pad: Beat FX 1 plays on the master while your finger is on the
   pad. Move up and down to change its level/depth. Lift your finger to take
   the effect off. Select **Stop template** when finished.

| NTS-3 control | MIDI (channel 1) | Recordbox function |
| --- | --- | --- |
| Total FX pad touch | CC 102 (on 127, off 0) | Beat FX 1 on the master while touched (`FX1Assign.MASTER`) |
| Total FX pad Y | CC 13, LSB CC 45 | Beat FX 1 level/depth (`FX1-1`) |

Touching puts the effect on the master alone, as the master assign button
does on screen; channel assignments made before the touch are cleared.
Pad X, FREEZE, the Total FX depth, the FX 1–4 pads, switches and effect
selection are not mapped: Recordbox has no Beat FX parameter control for
pad X, the NTS-3's effect numbers do not match Recordbox's effect list, and
its FX on/off switches send their state, which Recordbox's toggle buttons
would not follow. Use MIDI Learn for these. The template sends nothing back
to the NTS-3 and does not change its settings.

To have the NTS-3's tempo-synced effects follow the master deck, turn on
[MIDI clock output](MIDI-CLOCK.md#korg-nts-3-kaoss-pad-kit) to the NTS-3.
It is independent of this template.

Hardware check **NOT RUN**: the USB port name, the transmitted values and
the feel of the touch have not been tried on a real NTS-3. Synthetic replay
tests cover the two mapped controls and the unmapped ones.

Source: Korg, *NTS-3 kaosspad kit MIDI Implementation*, version 1.00
(2024-09-02), transmitted data, distributed on [korg.com](https://www.korg.com/)
under NTS-3 kaoss pad kit support downloads.
