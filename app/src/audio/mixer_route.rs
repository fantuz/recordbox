//! A route is fixed for the lifetime of one device stream. The second pair is
//! either hardware deck 2 or a headphone mix, never both.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputRoute {
    Internal {
        master: usize,
        phones: Option<usize>,
    },
    External {
        decks: [usize; 2],
    },
}

impl OutputRoute {
    pub(crate) fn internal(channels: u16, master: u16, phones: Option<u16>) -> Self {
        let channels = usize::from(channels);
        let master = if usize::from(master) + 1 < channels {
            usize::from(master)
        } else {
            0
        };
        let phones = phones
            .map(usize::from)
            .filter(|h| h + 1 < channels && h.abs_diff(master) >= 2);
        Self::Internal { master, phones }
    }

    pub(crate) fn external(
        channels: u16,
        pairs: [u16; 2],
        requested_rate: u32,
        actual_rate: u32,
        saved_device: &str,
        actual_device: &str,
    ) -> Result<Self, &'static str> {
        if saved_device.is_empty() || saved_device != actual_device {
            return Err("External mixer requires the selected device. Re-select Internal before changing devices.");
        }
        if actual_rate == 0 || (requested_rate != 0 && requested_rate != actual_rate) {
            return Err("External mixer sample rate is unavailable on this output.");
        }
        let decks = pairs.map(usize::from);
        if decks[0] == decks[1]
            || decks
                .iter()
                .any(|c| c % 2 != 0 || c + 1 >= usize::from(channels))
        {
            return Err("External mixer requires two distinct stereo output pairs on one device.");
        }
        Ok(Self::External { decks })
    }

    pub(crate) fn pairs(self) -> (usize, Option<usize>) {
        match self {
            Self::Internal { master, phones } => (master, phones),
            Self::External { decks: [a, b] } => (a, Some(b)),
        }
    }
}

/// Selecting an occupied pair swaps decks atomically, including on four-channel devices.
pub(crate) fn assign_pair(pairs: &mut [u16; 2], deck: usize, first: u16) {
    if pairs[1 - deck] == first {
        pairs.swap(0, 1);
    } else {
        pairs[deck] = first;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_never_falls_back_to_another_device_rate_or_pair() {
        for (count, pairs) in [
            (2, [0, 2]),
            (3, [0, 2]),
            (4, [0, 0]),
            (4, [0, 1]),
            (8, [3, 6]),
            (4, [0, 4]),
            (8, [0, u16::MAX]),
        ] {
            assert!(OutputRoute::external(count, pairs, 0, 44100, "usb", "usb").is_err());
        }
        for (requested, actual, saved, device) in [
            (0, 0, "usb", "usb"),
            (48000, 44100, "usb", "usb"),
            (0, 44100, "", ""),
            (0, 44100, "usb", "default"),
        ] {
            assert!(OutputRoute::external(4, [0, 2], requested, actual, saved, device).is_err());
        }
    }

    #[test]
    fn stereo_pair_changes_preserve_isolation() {
        let mut pairs = [0, 2];
        assign_pair(&mut pairs, 1, 0);
        assert_eq!(
            OutputRoute::external(4, pairs, 0, 44100, "a", "a")
                .unwrap()
                .pairs(),
            (2, Some(0))
        );
        assign_pair(&mut pairs, 0, 6);
        assert_eq!(
            OutputRoute::external(8, pairs, 48000, 48000, "a", "a")
                .unwrap()
                .pairs(),
            (6, Some(0))
        );
    }

    #[test]
    fn internal_still_tolerates_legacy_preferences() {
        assert_eq!(OutputRoute::internal(2, 4, Some(0)).pairs(), (0, None));
        assert_eq!(OutputRoute::internal(4, 0, Some(1)).pairs(), (0, None));
        assert_eq!(OutputRoute::internal(4, 2, Some(0)).pairs(), (2, Some(0)));
    }
}
