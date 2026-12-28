//! Render the latest device-list observation separately from stream recovery.
pub(super) fn label(
    lost: bool,
    state: &Option<Option<Vec<String>>>,
    selected: Option<&str>,
    device: &str,
    rate: u32,
) -> (String, bool) {
    if lost {
        if let Some(name) = selected {
            let finding = match state {
                Some(None) => " Last device scan timed out.",
                Some(Some(devices)) if !devices.iter().any(|device| device == name) => {
                    " Not in the last device scan."
                }
                _ => "",
            };
            return (
                format!("Waiting for \"{name}\".{finding} No other output will be used."),
                true,
            );
        }
        return (
            if matches!(state, Some(None)) {
                "Waiting for the system default. Last device scan timed out."
            } else {
                "Waiting for the system's default audio output."
            }
            .to_owned(),
            true,
        );
    }
    match (state, selected) {
        (None, _) => ("Looking for audio devices…".to_owned(), false),
        (Some(None), _) => (
            "The audio device list timed out. No output was changed.".to_owned(),
            true,
        ),
        (Some(Some(devices)), Some(name)) if !devices.iter().any(|device| device == name) => (
            format!("\"{name}\" is not in the latest audio device list. Refresh to check again."),
            true,
        ),
        _ if device.is_empty() => (format!("Running at {rate} Hz."), false),
        _ => (format!("Running at {rate} Hz on {device}."), false),
    }
}

#[cfg(test)]
mod tests {
    use super::label;

    #[test]
    fn distinguishes_a_timed_out_scan_from_an_absent_named_output_during_recovery() {
        let selected = Some("Booth");
        let (timed_out, warn) = label(true, &Some(None), selected, "", 48_000);
        assert!(warn && timed_out.contains("Last device scan timed out"));
        assert!(timed_out.contains("No other output will be used"));
        assert!(!timed_out.contains("Not in the last device scan"));

        let (absent, warn) = label(
            true,
            &Some(Some(vec!["Speakers".into()])),
            selected,
            "",
            48_000,
        );
        assert!(warn && absent.contains("Not in the last device scan"));
        assert!(absent.contains("No other output will be used"));
        assert!(!absent.contains("timed out"));

        let (listed, warn) = label(
            true,
            &Some(Some(vec!["Booth".into()])),
            selected,
            "",
            48_000,
        );
        assert!(warn && listed.contains("Waiting for"));
        assert!(!listed.contains("Not in") && !listed.contains("timed out"));
    }

    #[test]
    fn preserves_default_and_running_device_status() {
        let (pending_default, warn) = label(true, &Some(None), None, "", 48_000);
        assert!(
            warn && pending_default.contains("system default")
                && pending_default.contains("timed out")
        );
        assert_eq!(
            label(false, &Some(Some(vec![])), None, "Mixer", 96_000),
            ("Running at 96000 Hz on Mixer.".into(), false)
        );
        assert_eq!(
            label(false, &None, None, "", 48_000),
            ("Looking for audio devices…".into(), false)
        );
    }
}
