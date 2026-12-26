//! Preferences → Audio → Exclusive mode on Linux (#296): reserve a direct card output so
//! PipeWire or PulseAudio release the card, then open it directly.

use super::*;
use crate::audio::linux_reserve;

const LABEL: &str = "Exclusive mode (direct to the sound card)";
/// Shown next to the toggle, and as a notice when it is turned on.
pub(super) const WARNING: &str = "While exclusive mode is on, other applications and system sounds can't play through this card, and Bluetooth outputs aren't available. They come back when you turn it off or quit.";
const NOT_DIRECT: &str =
    "Exclusive mode needs a direct card output: choose the card's hw:CARD=… output above.";

/// Whether exclusive mode applies to the selected output (`hw:` or `plughw:`).
fn applies(device: Option<&str>) -> bool {
    device.and_then(linux_reserve::direct_pcm).is_some()
}

/// What exclusive mode did for the open output.
fn status(path: Option<&crate::audio::OutputPath>) -> Option<String> {
    let path = path?;
    if path.host == linux_reserve::EXCLUSIVE_HOST {
        return Some("The card is reserved for Recordbox and opened directly.".to_owned());
    }
    path.exclusive_fallback.clone()
}

/// Turn exclusive mode on or off and reopen the output. A refused card is reported before
/// anything closes, so the output that was playing stays, without exclusive mode; the other
/// settings are not touched. If the card closed first and did not reopen, recovery reopens the
/// selected output with the setting that stays.
fn set_exclusive(app: &mut App, on: bool) {
    app.prefs.audio_exclusive = on;
    crate::prefs_ext::set_stream_opts(&app.prefs);
    let device = app.prefs.audio_device.clone();
    match app.player.switch_device(device.as_deref()) {
        Ok(()) if on => app.toast(WARNING),
        Ok(()) => {}
        Err(error) => {
            if on {
                app.prefs.audio_exclusive = false;
                crate::prefs_ext::set_stream_opts(&app.prefs);
            }
            app.toast_err(error.to_string());
        }
    }
}

pub(super) fn toggle_block(app: &mut App, ui: &mut Ui) {
    let applies = applies(app.prefs.audio_device.as_deref());
    let mut exclusive = app.prefs.audio_exclusive;
    let toggled = ui
        .add_enabled_ui(applies, |ui| toggle(ui, &mut exclusive, LABEL))
        .inner;
    if toggled && exclusive != app.prefs.audio_exclusive {
        set_exclusive(app, exclusive);
    }
    if !applies {
        note(ui, NOT_DIRECT);
    }
    note(ui, WARNING);
    if applies
        && app.prefs.audio_exclusive
        && !app.player.lost.load(std::sync::atomic::Ordering::Relaxed)
    {
        let timing = app.player.output_timing();
        if let Some(line) = status(timing.as_ref().map(|timing| &timing.path)) {
            note(ui, &line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::OutputPath;

    #[test]
    fn only_direct_card_outputs_offer_exclusive_mode() {
        assert!(applies(Some("hw:CARD=Audio,DEV=0")));
        assert!(applies(Some("plughw:CARD=PCH,DEV=0")));
        for other in [
            None,
            Some("default"),
            Some("pipewire"),
            Some("pulse"),
            Some("dmix:CARD=PCH,DEV=0"),
        ] {
            assert!(!applies(other), "{other:?}");
        }
        assert!(NOT_DIRECT.contains("hw:CARD="));
    }

    #[test]
    fn the_status_says_whether_the_card_was_reserved() {
        assert_eq!(status(None), None);
        let shared = OutputPath {
            host: "ALSA".into(),
            exclusive_fallback: None,
            ..Default::default(),
        };
        assert_eq!(status(Some(&shared)), None);
        let reserved = OutputPath {
            host: linux_reserve::EXCLUSIVE_HOST.into(),
            exclusive_fallback: None,
            ..Default::default(),
        };
        assert_eq!(
            status(Some(&reserved)).as_deref(),
            Some("The card is reserved for Recordbox and opened directly.")
        );
        let direct = OutputPath {
            host: "ALSA".into(),
            exclusive_fallback: Some("no session D-Bus".into()),
            ..Default::default(),
        };
        assert_eq!(status(Some(&direct)).as_deref(), Some("no session D-Bus"));
    }

    #[test]
    fn the_warning_names_what_stops_working_and_when_it_comes_back() {
        for part in [
            "other applications and system sounds",
            "Bluetooth outputs aren't available",
            "turn it off or quit",
        ] {
            assert!(WARNING.contains(part), "{part}");
        }
    }
}
