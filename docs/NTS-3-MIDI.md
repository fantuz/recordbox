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

## If the pad behaves unexpectedly

- **The effect stays on after lifting.** Select **Stop template** on the
  original input. This releases its touch assignment even if the lift message
  was lost. Disconnecting that input also releases it. To switch ports, stop
  the old template before applying it to the new input. Selecting another
  device in the MIDI editor alone leaves the first connection active.
- **Touch works but depth does not move.** Check that the input sends both
  CC 13 and CC 45 on channel 1. CC 13 stores the coarse position. Recordbox
  keeps the previous depth until a fine byte arrives on CC 45. A later CC 45
  can adjust the last position on that connection. After reconnecting, a
  lone CC 45 is ignored until a fresh CC 13 arrives. Y movement alone never
  assigns the effect to the master.

## Software replay

The [template tests](../app/src/midi/profile_depth_tests.rs) replay these
channel 1 messages in hexadecimal through Recordbox's MIDI input and FX state.

| Message | Expected result |
| --- | --- |
| `B0 66 7F` | Hold Beat FX 1 on the master alone |
| `B0 0D 40` | Keep the previous depth and store the coarse position |
| `B0 2D 00` | Set depth to 8192 on the 0–16383 scale, the exact midpoint |
| `B0 66 00` | Release the master assignment |

An in-memory comparison checks 128 distinct positions from 128 single CC 13
messages with a test-only 7-bit mapping. The included template checks 16,384
positions from 16,384 complete CC 13/45 pairs. Each pair yields one depth
update. These counts describe decoder precision. They do not measure USB
throughput, touch latency or the resolution actually sent by the device.

**Hardware check NOT RUN.** The USB port name, values and timing on a real
NTS-3, and the feel and audible response of the pad still need verification.

Source: Korg, *NTS-3 kaosspad kit MIDI Implementation*, version 1.00
(2024-09-02), transmitted data, distributed on [korg.com](https://www.korg.com/)
under NTS-3 kaoss pad kit support downloads.
