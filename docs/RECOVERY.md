# Recovery during a set

## Returning to a previous version after the 0.11.10 upgrade

Close every copy of Recordbox before upgrading. Save a separate Recordbox
library backup and keep the dated database snapshot created alongside the
library during the upgrade. For a schema 5 library its name follows
`library.v5-<timestamp>.bak.db`.

Older versions cannot open schema 6. To go back, preserve the upgraded
library and its sidecar files together, then restore a compatible pre-upgrade
backup in a separate location. A dated database snapshot is a SQLite file,
not a Recordbox backup ZIP. Keep the original snapshot intact. Check tracks,
playlists, cues and waveforms in the restored copy before using it. Changes
made after the backup remain in the upgraded library only.

## Display failure (#130)

On Windows, a failed window reopens with the other graphics API. On Linux, an
error returned by the window gets a fresh OpenGL context. A session gets up to
three replacement windows in a row; a window that stayed up for 10 minutes
before failing resets that count, so a graphics reset late in a long set still
gets its replacements. The replacement borrows the same running session. The player,
loaded decks, recorder, MIDI hub, library connection and background jobs stay
alive between windows. A notice identifies the replacement renderer.

A Direct3D 12 device loss or out-of-memory signal requests a redraw and a
window restart. Validation and internal errors go to the log. Deliberately
destroying a device during teardown is expected. The recovery renderer applies
to this session only. The existing Direct3D 12 trial and next-start fallback
rules still apply, including protection for a newly saved preference.

An ordinary quit, an application creation error or a shutdown in progress
does not trigger recovery. On Windows, an unwind outside the application
callbacks after startup is treated as a window failure too. macOS Quit and
screenshot mode keep their existing exit handlers. A driver hang, process
termination, system crash or a fourth quick window failure can still end a set.
Save any work when the display returns.

The replacement creates a fresh UI context and discards old graphics handles.
The MIDI wake worker follows the new context. A background job already in
flight may still wake the old one, so the replacement checks for updates
at least every 250 ms while the event loop can draw. Linux reuses the same
signal relay and Windows installs its close hook on the new window.

## Window recovery limits (#338)

| Situation | Current behavior and test status |
| --- | --- |
| macOS window or renderer failure | The session has no replacement-window path. Restart the app and reopen your work after an error. |
| Linux window error | Recordbox can replace the window when the window runner returns an error. A renderer panic outside the application callbacks can still end the session. |
| Windows window failure | The replacement path also handles a qualifying panic after startup. The software tests inject failures and check that the same session continues. |
| Real GPU reset or driver hang | NOT RUN. A simulated out-of-memory error or window failure does not qualify a physical device reset. |

If a MIDI poll panics, it restores the timestamp of the last successful poll. The hidden-window worker can then resume in queue order after the normal idle interval. UI-only actions still need a successful frame to run. See the [controller routing notes](ENGINEERING.md#controller-presses-without-a-frame-117).

## Interface errors (#130)

A panic in interface code skips that frame. Playback, the controllers, the recorder and the
library connection go on, the panic is logged (one full backtrace per 10 seconds) and a notice
asks you to save your work and restart when you can. Work the interface does for another deck
(painting it, its pads, a load) runs with that deck in place as the active one; when that work
panics, the deck you chose is put back before the frame ends, so the keyboard, the browser and
LOAD keep acting on it, and each deck keeps its own Q and loop size.

## Controller recovery (#128)

A failed input message is skipped. When calculating a controller's lamps
fails, only that controller's feedback pauses for one second. The other
controllers receive their updates on the same pass. Input stays available
and a later refresh uses the latest state. The port scanner also survives a
failed scan. Repeated failure while actually transmitting lamp data still
uses the bounded output retry policy. Follow the reconnect prompt if it
appears. See [the audio fault policy](ENGINEERING.md#how-this-is-checked)
for separate deck, sampler and effects recovery.

## Session log (#94)

Use **Help → Open the App Log Folder**, or the folder shown in **About recordbox**,
to find `logs/recordbox.log`. The current
file and four archives hold up to 5 MiB each. During normal operation, the
log worker writes queued diagnostics and requests a sync about once a second,
with an immediate sync attempt for each warning or error. A burst of ordinary
events leaves room for urgent diagnostics. On overload, look for a dropped
entry count. Diagnostic text is truncated at a UTF-8 boundary. Review the
contents before sharing a log.

An orderly exit gives the worker one second to process prior entries and
sync the closing line. A failed final sync leaves the session marker in place.
An interrupted-session warning can therefore also indicate a storage problem.
The last recorded timestamp alone cannot identify a shutdown cause or prove
how many entries survived a power loss.

## Hardware-free regression checks

- `renderer::tests` checks the retry limit, saved preferences, ordinary exits
  and application creation errors. The Windows suite also injects a panic.
- `a_window_failure_keeps_the_same_player_and_midi_hub_rendering` uses an
  isolated library, a short generated WAV and an in-memory controller hub.
  It injects a window error, renders deck audio across the gap, then checks
  identity and rendering in a second egui context.
- `a_controller_wakes_the_new_window_after_recovery` checks that a controller
  repaint reaches the replacement context.
- `a_contained_panic_on_another_deck_leaves_the_chosen_deck_active` panics while
  another deck is in place and checks the active deck, its Q and loop size afterwards.
- `a_faulty_lamp_mapping_only_pauses_its_own_feedback` injects a fault under
  a lock and checks the next device and the one-second retry.
- `applog::tests` exercises queue overflow, final drain, failed sync, retry,
  rotation and interrupted-session detection in temporary directories.

These tests do not reset a physical GPU, interrupt a machine's power supply
or measure the durability of a particular storage device.
