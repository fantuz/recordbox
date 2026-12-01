use super::{hot_cue_persistence_tests::isolated, App, NodeKind, Track};

#[test]
fn rejected_playlist_and_tag_edits_keep_the_previous_state() -> anyhow::Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::rejected_playlist_and_tag_edits_keep_the_previous_state"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: false,
                },
            );
            let track = app.db.insert_track(&Track {
                path: dir.join("track.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            let playlist = app.db.create_node(0, "Set", NodeKind::Playlist, None)?;
            app.db.set_playlist_tracks(playlist, &[track])?;
            app.reload_playlists();
            let category = app.db.add_mytag(0, "Use")?;
            let tag = app.db.add_mytag(category, "Warm-up")?;
            app.reload_tags();

            // An invalid track ID fails after the playlist has been deleted and partially reinserted.
            app.add_to_playlist_force(playlist, &[i64::MAX]);
            assert_eq!(app.db.playlist_tracks(playlist)?, [track]);
            assert!(app.db.conn.is_autocommit());
            assert!(app
                .toasts
                .last()
                .unwrap()
                .text
                .starts_with("Could not save the playlist changes"));

            // A failure on the second selected row keeps the first row unchanged as well.
            let before = app.track_tags.clone();
            app.set_tag(&[track, i64::MAX], tag, true);
            assert_eq!(app.track_tags, before);
            assert_eq!(app.db.track_tags()?, before);
            assert!(app.db.conn.is_autocommit());
            assert!(app
                .toasts
                .last()
                .unwrap()
                .text
                .starts_with("Could not save the My Tag changes"));

            app.set_tag(&[track], tag, true);
            assert_eq!(app.track_tags, app.db.track_tags()?);
            assert!(app.track_tags[&track].contains(&tag));
            Ok(())
        },
    )
}
