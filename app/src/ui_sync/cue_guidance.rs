use crate::rbimport::writeback::Field;

const XML_CUE_WORKFLOW: &str = "Keep your cue edits in Recordbox. In File → Export Collection in xml format…, save a separate XML file. Import it in AlphaTheta Rekordbox and verify the cue positions in a test library before relying on them. The XML export itself does not change master.db.";

pub(super) fn blocked_row_help(field: Field, reason: &str) -> Option<&'static str> {
    // Other blocked Cue rows can be conflicts, bad slots, or ambiguous cue
    // identities. Do not imply XML will resolve those cases.
    (field == Field::Cues && [
        "Cue timing needs native seek data",
        "Creating or retiming cues needs native seek data",
    ].iter().any(|message| reason.contains(message))).then_some(XML_CUE_WORKFLOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_existing_native_timing_blockers_point_to_collection_xml() {
        for reason in [
            "Unsupported local edit: Cue timing needs native seek data; only existing cue labels, colors and removals can be written",
            "Creating or retiming cues needs native seek data; this pilot supports labels, colors, hot pad reassignment and removals",
        ] {
            let guidance = blocked_row_help(Field::Cues, reason).expect("guide for a timing blocker");
            assert!(guidance.contains("File → Export Collection in xml format…"));
            assert!(guidance.contains("verify the cue positions in a test library"));
            assert!(guidance.contains("does not change master.db"));
        }
    }

    #[test]
    fn unrelated_blocks_do_not_advertise_a_workaround() {
        for reason in ["Already applied", "Two cues share the same slot and times; their identities are ambiguous",
                       "Unknown hot cue slot", "The desktop library also changed"] {
            assert!(blocked_row_help(Field::Cues, reason).is_none(), "{reason}");
        }
        assert!(blocked_row_help(Field::Grid, "Cue timing needs native seek data").is_none());
    }
}
