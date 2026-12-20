use crate::rbimport::writeback::{cues::text, Field};

const XML_CUE_WORKFLOW: &str = "Keep your cue edits in Recordbox. In File → Export Collection in xml format…, save a separate XML file. Import it in AlphaTheta Rekordbox and verify the cue positions in a test library before relying on them. The XML export itself does not change master.db.";

pub(super) fn blocked_row_help(field: Field, reason: &str) -> Option<&'static str> {
    // Only the cue timing holds that an XML import can resolve point to it.
    // Conflicts, bad slots, ambiguous identities and a differing beat grid
    // (which an XML import would overwrite as well) do not. On a synced
    // library, rekordbox numbers the cue rows an XML import creates itself.
    (field == Field::Cues
        && [
            text::SEEK_DATA,
            text::FILE_TYPE,
            text::NO_MIRROR,
            text::SYNCED_NEW_ROWS,
        ]
        .iter()
        .any(|message| reason.contains(message)))
    .then_some(XML_CUE_WORKFLOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_native_timing_holds_point_to_collection_xml() {
        for reason in [
            text::SEEK_DATA.to_owned(),
            format!("{} (FileType 16)", text::FILE_TYPE),
            text::NO_MIRROR.to_owned(),
            text::SYNCED_NEW_ROWS.to_owned(),
        ] {
            let guidance = blocked_row_help(Field::Cues, &reason).expect("guide for a timing hold");
            assert!(guidance.contains("File → Export Collection in xml format…"));
            assert!(guidance.contains("verify the cue positions in a test library"));
            assert!(guidance.contains("does not change master.db"));
        }
    }

    #[test]
    fn unrelated_blocks_do_not_advertise_a_workaround() {
        for reason in [
            "Already applied",
            "Two cues share the same slot and times; their identities are ambiguous",
            "Unknown hot cue slot",
            "The desktop library also changed",
            text::GRID_DIFFERS,
            text::NO_GRID,
        ] {
            assert!(blocked_row_help(Field::Cues, reason).is_none(), "{reason}");
        }
        assert!(blocked_row_help(Field::Grid, text::SEEK_DATA).is_none());
    }
}
