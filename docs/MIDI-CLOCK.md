# MIDI clock output

Recordbox can send MIDI clock to one MIDI output so that an external effects
unit's tempo-synced effects (delays, loopers, beat repeats, LFOs) follow the
master deck. It is off by default and never picks an output by itself.
Recordbox does not follow incoming MIDI clock.

Hardware check **NOT RUN**: no effects unit, controller, Mac or Windows
machine was available. The schedule, the master-deck reading and the port
handling are covered by device-free tests, and the clock thread's timing was
measured against a fake output (see [Timing](#timing)).

## Turn it on

1. Open **MIDI → Controller setup** and scroll to **MIDI clock output**.
2. Choose the output under **Output**. An output that is also a connected
   controller's feedback (lamp) output is marked "feedback of …". On Windows
   an output can have one user, so that controller's lamps stay off while the
   clock uses its output; on macOS and Linux both keep working.
3. Tick **Send MIDI clock**. The status line reads
   `Sending to "…" · 128.0 BPM · started` (or `stopped`).
4. Leave **Send Start and Stop with the master deck** on if the device should
   restart its beat count when the master deck plays (see
   [Start and Stop](#start-and-stop)).
5. Set **Clock delay** if the device's beat is early or late against what you
   hear (see [Clock delay](#clock-delay)).

The settings are saved with the other MIDI preferences. If the output is
unplugged, the status line says Recordbox is waiting for it; the clock
resumes when it comes back, even under a new system identity. If the output
cannot be opened (another program holds it, or a send fails), Recordbox tries
again after 1 s, then 2, 4 and up to 8 s. Two outputs with the chosen name are
never guessed between: disconnect one. In scripted test runs and with
`PREPDECK_MIDI_NO_OUT=1`, MIDI outputs stay closed and the status line says so.

## What is sent

The bytes follow the System Real-Time messages of *The Complete MIDI 1.0
Detailed Specification* (The MIDI Association, document version 96.1, third
edition; [midi.org](https://midi.org/midi-1-0-detailed-specification)):

| Message | Byte | When |
| --- | --- | --- |
| Timing Clock | `F8` | 24 per beat (quarter note), all the time while enabled |
| Start | `FA` | Right before the clock that is the master deck's beat, when it starts playing |
| Stop | `FC` | When the master deck stops, unloads or the sampler becomes the sync master; when **Send Start and Stop** is switched off; when the clock is switched off or moved to another output |

Continue (`FB`) and Song Position Pointer (`F2`) are not sent. Recordbox's
beat grids say where beats are, not which beat starts a bar of the receiver's
song, and the pointer's 14-bit range ends after 16,383 sixteenths (about 32
minutes at 128 BPM). Every play therefore sends Start, so the device counts
from the deck's beat. Clock continues after Stop, so the device keeps the
tempo between tracks.

## Tempo source

The clock follows the BEAT SYNC **MASTER** deck, as the deck header shows it:

- **Playing:** the rate its beats pass, from the beat grid's beat length at the
  playhead and the speed the audio engine applies (TEMPO, pitch bend and
  nudge, and BEAT SYNC's own correction). A nudge or a tempo-changing grid
  moves the clock with the music.
- **Stopped:** the beat length at the playhead times TEMPO, the tempo it will
  play at.
- **Scratching, playing in reverse or searching:** the TEMPO rate is held and
  the phase lock pauses.
- **No track, no beat grid, or the sampler as sync master:** the last tempo is
  held (120 BPM before any). Following the sampler's own BPM is not
  implemented.

The clock sends 20–300 BPM; a tempo outside this range is clamped. A deck at
TEMPO −100 % (speed zero) holds the last tempo.

## Start and Stop

When the master deck starts playing, Recordbox moves its clock onto the deck's
beats and sends Start right before the clock that falls on the deck's next
beat, so the device's first beat lands on one of the deck's. If the deck is
less than 1/16 beat past a beat (it started on a cue), Start goes with the next
clock, at most one clock later, and the phase lock catches up.

While Start is in force, a phase lock keeps every 24th clock on the deck's
beat: it smooths the error between the clock's place in its beat and the
deck's, ignores errors under 0.004 beat (about 2 ms at 128 BPM) and changes
the clock's tempo by at most 4 %. A jump of the deck (an unquantized cue, a
master deck that is not beat-synced) is caught up at that rate: a quarter beat
takes about three seconds at 128 BPM. Beat Jump, loops and quantized cues keep
the deck's place in its beat and need no correction. Changing the master deck
while it plays does not restart the device.

With **Send Start and Stop** off, the device gets tempo only. Its beat count
is its own, and the clock's tempo is exactly the master's, without phase
correction.

## Clock delay

The device hears the deck through Recordbox's audio output, which is later
than the MIDI path by the audio buffer and converter latency. **Clock delay**
(−100 to +200 ms, default 0) sends the clock that much later than the deck's
beat, so a delay's repeats land on the beat. A practical setting: start with
the output latency that **Preferences → Audio** shows (a driver estimate, when
the driver gives one), play a track with a clear kick, put a 1/4-beat delay
on the device and adjust until the repeats stop flamming. The phase lock applies the delay only while Start is in
force.

## Timing

The clock runs on its own `midi-clock` thread, never on the audio callback.
Each clock is due one interval after the previous clock's deadline, never one
interval after the thread happened to wake, so late wake-ups do not add up.
After each clock the thread reads the master deck under the deck's own lock,
waiting at most 2 ms (a busy lock keeps the previous reading), and plans the
next clock. It allocates nothing per clock. It sleeps until shortly before
the deadline and yields for the last 250 µs. On Windows it holds a 1 ms system
timer while it runs; on all systems it asks for the controller threads'
priority. If it falls more than 100 ms behind (a suspended machine), it starts
a new schedule instead of sending a burst. A separate `midi-clock-ports`
thread looks for the output once a second.

Device-free tests (`midi::clock_out::tests`):

- 100,000 simulated clocks at 128 BPM, each woken up to 5 ms late, end on the
  ideal schedule to within 1 µs.
- A tempo change takes effect from the next clock; no clock is lost or added.
- Start lands on the deck's next beat to within 1 ns of simulated time, and
  every 24th clock after it on the deck's beats; Stop follows a pause within
  two clocks.
- A deck started on its beat, with 0 and 10 ms of delay, is caught up within
  16 beats to 0.006 beat; a quarter-beat jump is caught up in under 8 s at
  128 BPM; the correction never exceeds 4 %.
- 20,000 clocks reading a real deck, planning and sending to a recorder make
  no heap allocation, deallocation or reallocation.
- A fake output that disappears and returns, a failed send (retried after the
  back-off), switching off (Stop is the last byte), an unchosen output, a
  session without MIDI output and two outputs with one name.

The thread-timing test runs the real clock thread against a fake output for
1.2 s each at 90, 128 and 174 BPM, changing tempo between them, and asserts a
median interval error under 1.5 ms, a 95th percentile under 8 ms and less than
10 ms of drift across each segment. Measured on the development sandbox
(Linux, 2 virtual cores, test thread at normal priority while other builds
ran at lower priority), 31 Dec 2026:

| Tempo | Intervals | Ideal interval | Median error | 95th percentile | Largest | Drift over the segment |
| --- | --- | --- | --- | --- | --- | --- |
| 90 BPM | 37 | 27.778 ms | < 0.001 ms | 0.001 ms | 0.001 ms | < 0.001 ms |
| 128 BPM | 53 | 19.531 ms | < 0.001 ms | 0.018 ms | 0.029 ms | < 0.001 ms |
| 174 BPM | 72 | 14.368 ms | < 0.001 ms | 0.013 ms | 0.017 ms | < 0.001 ms |

The bounds are far wider than these figures because a shared CI runner can
delay any thread by milliseconds. To print the figures on another machine:

```sh
cargo test --locked --manifest-path app/Cargo.toml --bin recordbox midi::clock_out::tests::the_clock_thread -- --nocapture
```

These figures time the call into the output, not the bytes on a USB or DIN
cable. Jitter and latency through real drivers on Windows, macOS and Linux,
and through the effects units below, are **NOT RUN**.

## Korg NTS-3 kaoss pad kit

The NTS-3 takes MIDI and clock over its USB-C port. According to its owner's
manual (Korg, *NTS-3 kaoss pad kit Owner's Manual*, E1, "MIDI connectivity"
and "Global parameters"):

- **MIDI Clock Source** at its default, **Auto**, follows clock that arrives
  over USB and returns to its internal clock when none arrives. **Internal**
  ignores it. A cable in **SYNC IN** takes priority over both.
- The default **Tempo range** is narrow, 56–240 BPM; the wide range is
  10–600 BPM. Recordbox sends 20–300 BPM, so choose the wide range if your
  master tempo goes below 56 BPM.
- Windows' built-in USB-MIDI driver lets only one application use the NTS-3 at
  a time; Korg recommends its own driver. Inside Recordbox, the clock and the
  [NTS-3 template](NTS-3-MIDI.md) share it: on Windows the clock takes the
  output from the template's feedback, which sends nothing anyway.

Setup: connect the NTS-3 by USB and leave MIDI Clock Source at Auto. Choose
the NTS-3's output under **MIDI clock output** and tick **Send MIDI clock**.
Its tempo-synced effects should then follow the master deck. Whether and how
it acts on Start and Stop is set out in Korg's *NTS-3 kaosspad kit MIDI
Implementation* (cited in [NTS-3-MIDI.md](NTS-3-MIDI.md)), which was not
checked here. Hardware check **NOT RUN**: neither the NTS-3's response to this
clock nor its USB port name has been tried.

## Korg KAOSS PAD V

Korg's *KAOSS PAD KPV MIDI Implementation* (revision 1.30, 2026-02-12, from
the KAOSS PAD V downloads on [korg.com](https://www.korg.com/); distributed
under Korg's licence, so it is cited here and not reproduced) says:

- The KAOSS PAD V follows Timing Clock only when its **MIDI Clock** global
  setting is **External** or **Auto**. Start, Continue and Stop are not among
  the messages it recognises, so Recordbox's clock sets its tempo but
  **Send Start and Stop** does not start or stop anything on it. Its BPM runs
  20.00–300.00, the range Recordbox sends.
- Its pad X, pad Y and touch for each of the two touch points, the FX depth
  knob, the level slider and touch hold send note or control change numbers
  that the user sets (global MIDI message settings, or Korg's editor). The
  document gives no factory numbers for them.
- Its Device Inquiry reply identifies it as Korg (42h), family 79 01, member
  00 00. Recordbox does not send Device Inquiry.

Setup for the clock: set the KAOSS PAD V's MIDI Clock to Auto or External,
choose its output under **MIDI clock output** and tick **Send MIDI clock**.

There is no built-in KAOSS PAD V template. Because the pad's numbers are user
settings, a template would only work after you set the numbers it expects on
the unit, and a new built-in template also changes the **Template…** menu
whose reference images the Linux pull-request gallery compares; those images
could not be captured where this was written. Use MIDI Learn instead: assign
control changes to pad Y 1 and pad touch 1 on the unit's global MIDI channel,
then in the **MIDI** window learn pad Y 1 as **FX1-1 LevelDepth** and pad
touch 1 as **FX1-1 On**. A learned FX1-1 On toggles at each touch; holding
the effect only while the pad is touched, as the
[NTS-3 template](NTS-3-MIDI.md) does, needs a template row and is left to a
follow-up. Like the NTS-3, the unit processes its own audio input.

Hardware check **NOT RUN**: neither the clock nor MIDI Learn has been tried
on a KAOSS PAD V, and its USB port name is not known.

## How other DJ software does it

- **rekordbox** has no MIDI clock output of its own. In January 2022 Pioneer DJ
  staff on its forum pointed a user to Ableton Link and an iOS "Link to MIDI"
  bridge app instead ([thread](https://forums.pioneerdj.com/hc/it/community/posts/4414106343321-MIDI-clock)).
- **Traktor** sends MIDI clock from its master tempo when enabled in its
  preferences, to a Generic MIDI output; a play button in its Master Clock
  panel starts and stops the clock by hand
  ([Native Instruments](https://support.native-instruments.com/support/solutions/articles/69000879496-how-to-send-a-midi-clock-sync-signal-in-traktor)).
- **Mixxx** has no built-in MIDI clock output. One community project sends the
  sync leader's BPM and beat distance from a controller script to an Arduino
  that generates the clock, without latency compensation
  ([apmiller108/mixxx_midi_clock](https://github.com/apmiller108/mixxx_midi_clock)).

Recordbox follows the master deck directly, starts and stops with it and has a
delay setting. Ableton Link, the other common sync path, is not implemented.
