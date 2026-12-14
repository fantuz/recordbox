# XDJ-RX3 MIDI profile

The RX3 can control four recordbox software decks from its two physical decks. The bundled profile uses the deck labels and performance-pad layouts from AlphaTheta’s operating instructions. The MIDI addresses and display encodings come from the RX3 MIDI Message List E1. Verification covers software packet replay and audio rendering. Physical response and firmware-specific behavior still need confirmation on an RX3. [MIDI Message List E1](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_MIDI_Message_List_E1.pdf) · [Operating instructions](https://downloads.support.alphatheta.com/manuals/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_DRI1702C_manual.pdf)

## Connect and select decks

1. Connect the computer to the rear USB-B port. On the RX3 press **SOURCE**, select **SOFTWARE CONTROL**, then press **LOAD 1** and **LOAD 2** for the sides you want to control.
2. In recordbox select **PERFORMANCE**, open **MIDI** and select the main RX3 input. **XDJ-RX3 · built-in test profile** means the bundled map is already active. If a factory or user map is active, **Try RX3 profile** applies the bundled map for this connection and **Stop RX3 profile** restores the prior one. **Controller setup…** shows the selected mapping sources and the automatic-profile preference.
3. For four decks, choose a four-deck layout in recordbox. On the RX3 waveform screen, touch the left deck number to switch between 1 and 3, or the right deck number to switch between 2 and 4.
4. For software mixing, select **UTILITY / SHORTCUT → MIXER MODE → MIDI CONTROL**. Selecting **XDJ-RX3** gives the mixer to the hardware. Choose the audio device and headphone outputs separately. AlphaTheta documents the dedicated PC and Mac audio driver. [Operating instructions, pp. 110–111, 116](https://downloads.support.alphatheta.com/manuals/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_DRI1702C_manual.pdf#page=110)

## Decks, browser and mixer

| Group | Bundled profile behavior |
| --- | --- |
| Transport | PLAY/PAUSE, CUE, search, previous/next track, reverse, SLIP, QUANTIZE, master deck, BEAT SYNC, tempo range and master tempo. Hold BEAT SYNC for Instant Doubles. A second LOAD press within 300 ms also requests Instant Doubles. |
| Jog and tempo | The platter top controls scratch in Vinyl mode and the rim controls bend. SHIFT plus rotation searches. The pitch fader uses its 14-bit pair. The RX3’s five VINYL SPEED ADJUST values set the software braking time. |
| Needle and time | Touch the RX3 overview to seek. Needle Lock permits a seek during playback while the mapped platter is touched. A finger-off value leaves the position alone. Tap the time display for time mode or hold for Auto Cue. |
| Loops and memory | LOOP IN and OUT, long-press IN for four beats, RELOOP/EXIT, memory cue set/delete and both CALL buttons. CALL steps through memory cues or halves/doubles a running loop. |
| Browse and load | Rotate to select a track or folder, press to enter, BACK to return and LOAD to load the selected track on the addressed deck. SHIFT plus rotation zooms the waveform, SHIFT plus BACK changes browser area and SHIFT plus TAG opens related tracks. TRACK FILTER works from either modifier state. |
| Mixer | Four software-channel trims, three-band EQ, faders, headphone CUE, headphone level and cue/master mix, MASTER CUE and LINK CUE for browser preview monitoring, master level and crossfader. The three-position physical curve switch reports hex 00 for THRU, 40 for gradual and 7F for sharp. AUX TRIM controls the software sampler. |
| Colour FX | SPACE, DUB ECHO, SWEEP, NOISE, CRUSH and FILTER, with a selection lamp, four channel COLOR knobs and the shared PARAMETER knob. |
| Beat FX | All 14 labeled effects, BEAT left/right, tap/auto BPM, relative TIME, LEVEL/DEPTH and ON/OFF. SHIFT plus ON/OFF selects the next effect. The hardware selector and on-screen Beat FX banks share addresses. The X-PAD touch and physical ON/OFF send the same button packet and both toggle the software effect. |
| Beat FX target | CH1, CH2, MASTER, software decks assigned to crossfader A or B, and the software sampler at AUX. MIC clears the software target because its audio is processed by the hardware. Changing a software crossfader assignment updates the selected A/B group. |

The hardware serializes shift combinations into separate messages. A layer switch or a pad-bank change releases holds from that connection on the affected deck. Recordbox also releases an active gate if a pad comes up on its alternate SHIFT address. [Bundled mapping](../../app/src/midi/profiles/XDJ-RX3.csv)

Changing the left Slip Loop mode switch in MIDI Learn keeps the pad release layout. After a UI stall, queued pad actions, TIME turns and X-PAD positions expire after 500 ms. Releases still reach the original owner. In multi Color FX, turn the channel’s COLOR knob before using the shared PARAMETER control.

### X-PAD and TIME

The bundled profile maps both TIME (`B4 2D`) and the shifted address from the factory mapping (`B4 3C`) to the same relative adjustment. Confirm the shifted encoder on your firmware. The X-PAD press shares `B4 72` with ON/OFF. Moving a finger changes only the parameter.

- **Slider** (`B4 71`) moves across the selected effect’s TIME range. Pitch spans −50% to +100%, with unison at the center.
- **Beat** (`B4 73`) selects a step from that effect’s beat or pitch table and clears the millisecond override. The target is FX1 in single mode or its first slot in multi mode.
- **Reverb** keeps its current settings. The RX3 uses X-PAD for a dedicated cutoff control that the software reverb lacks. Slider calibration and touch behavior still need a physical comparison. [E1 table, page 2](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_MIDI_Message_List_E1.pdf#page=2) · [Effect ranges, pages 104–108](https://downloads.support.alphatheta.com/manuals/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_DRI1702C_manual.pdf#page=104)

## Performance pads

The table follows the positions printed on the RX3. The primary bank and its SHIFT pad-mode button use separate notes. An imported software mapping may assign these same physical banks to Keyboard, Key Shift, Pad FX or Sampler. The imported function names determine what those banks do. [Operating instructions, pp. 76–84](https://downloads.support.alphatheta.com/manuals/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_DRI1702C_manual.pdf#page=76)

| Pad-mode button | Primary bank | SHIFT plus pad-mode button |
| --- | --- | --- |
| HOT CUE | Eight hot cues in their assigned colours. SHIFT plus a pad deletes the cue. | Gate Cue. On a paused deck, a stored cue plays while its pad is held. PLAY converts the preview to ongoing playback. |
| BEAT LOOP | ¼, ½, 1, 2, 4, 8, 16 and 32 beats | Beat Loop 2. ¾, 1, 1½, 3, 5, 6, 7 and 9 beats. Press the active length again to exit. |
| SLIP LOOP | 1/16, ⅛, ¼, ½, 1, 2, ⅓ and ¾ beat. During playback each pad loops while held. The signal returns to the position the track reached in the background, including when the deck’s SLIP switch is off. | Release FX. The eight pads provide short Vinyl Brake, short Backspin, one-beat Echo Out, Mute, long Vinyl Brake, long Backspin, Build Up and Ducking. Holding SHIFT when pressing a pad latches its effect. Press the same shifted pad again to clear it. |
| BEAT JUMP | Back/forward pairs of 1, 2, 4 and 8 beats | Beat Jump 2. Back/forward pairs of ½, 2, 4 and 16 beats. With a running loop the same pads move both loop points and preserve the position within the loop. |

Short and long brake/backspin use ½ beat and four beats in recordbox. The standalone manual describes the lengths qualitatively. Selecting Release FX starts buffering the current track for Backspin. Pressing another pad starts its effect immediately. Build Up and Ducking use recordbox interpretations. Build Up halves a one-beat roll each beat through ½, ¼, ⅛ and 1/16. Ducking lowers the level on each beat, recovers over half a beat and fades to silence over four beats. Changing pad banks, disabling the profile, replacing a track or disconnecting clears a latched release effect. [Operating instructions, pp. 82–84](https://downloads.support.alphatheta.com/manuals/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_DRI1702C_manual.pdf#page=82)

## Feedback and hardware checks

The profile drives transport, loop, headphone, mode and FX lamps, hot cue colours, the independent channel meters, the current-position and cue markers on all four jog-display channels, the steady LOAD lamp and its track-change pulse. RX3 jog angles span 0–359 degrees with a separate high/low CC pair. The published 7F/7F pair hides an empty cue marker. [Controller feedback and packet checks](CONTROLLER-FEEDBACK.md)

The RX3 continues to render its own screens. The published MIDI interface supplies individual controls and jog indicators. Audio waveform transfer, artwork, on-device library transfer, USB media handling, microphone and booth audio, hardware recording, and effect-specific X-PAD slider calibration require other interfaces or the standalone unit. E1 lists MIDI software-control status separately from the hardware MIXER MODE switch. [MIDI Message List E1](https://downloads.support.alphatheta.com/software_info/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_MIDI_Message_List_E1.pdf)

### Audio routing and display verification

Recordbox defaults to internal mixing. For a software-mixer check, choose **MIDI CONTROL** on the RX3 and select distinct master and headphone pairs on the same audio device. Verify the actual channel names reported by the driver. With low levels and two easily distinguished tracks, close the second channel fader, select only its CUE and turn the headphone mix toward CUE. Listen for deck 1 on master and deck 2 in the headphones, then swap. Record the OS, driver, firmware, stereo pair order and any leakage or reversed channels.

**External mixer (experimental)** sends two stereo deck feeds from one audio callback. Stop playback and turn the hardware levels down before changing routing. Select **XDJ-RX3** under **MIXER MODE** on the unit. In **PERFORMANCE → Preferences → Audio → Configuration**, choose the named multichannel device and sample rate. Under **Input/Output** select **External**. The device must expose at least four usable output channels in one stream. Deck 1 starts on 1/2 and deck 2 on 3/4. These are software channel numbers. Verify their destinations on the actual driver and change the pairs if necessary. [Mixer settings, page 116](https://downloads.support.alphatheta.com/manuals/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_DRI1702C_manual.pdf#page=116)

Use different tracks and check each physical channel alone, then together. Confirm stereo orientation, cue isolation, and that fader, EQ and FX changes act only once. Check software stems and jog control independently. The hardware handles cue and mix. External uses two decks and disables software preview, sampler output, Automix, Mix Point Link and software REC. Switch back to **Internal** to restore your saved layout. The setting persists outside Performance. Actual RX3 driver channels, booth, microphone and physical recording remain unverified.

**Screen tests** should record the selected source. A flash drive, a computer serving tracks over [USB Link Export](https://downloads.support.alphatheta.com/manuals/all-in-one-dj-systems/XDJ-RX3/XDJ-RX3_DRI1702C_manual.pdf#page=32) and a live software-controlled deck use different paths. Test the [experimental computer source](../PRO-DJ-LINK-LIBRARY.md#xdj-rx3-usb-link-export) separately from software control. The RX3 renders its own display as it browses and plays exported tracks. Check names, artwork, overview, moving playhead, cues and touch response individually. The feature does not mirror a live software deck.

For a physical test, load different local tracks on decks 1 and 3. Hold a cue or Slip Loop on deck 1, switch the left deck to 3 and release. Check the responding track, returning playhead and lamps. Then check a computer-originated cue, a second successful load, and a track with silence followed by a loud passage against the jog marker, LOAD pulse and channel meter. Record the firmware version from **UTILITY → GENERAL → VERSION No.**, the OS, the exact input/output port names and the tested deck layers. One Linux report identifies the primary port as `XDJ-RX3:XDJ-RX3 MIDI 1 28:0`. The ALSA client address may vary. [Physical validation guide](CONTROLLER-FEEDBACK.md) · [Linux port report](https://github.com/chrisle/rbxport/pull/274)
