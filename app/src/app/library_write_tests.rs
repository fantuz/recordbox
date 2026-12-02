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

#[test]
fn rejected_playlist_tree_order_keeps_the_folder_and_children_unchanged() -> anyhow::Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::rejected_playlist_tree_order_keeps_the_folder_and_children_unchanged"
        ),
        |_| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let folder = app
                .db
                .create_node(0, "Destination", NodeKind::Folder, None)?;
            let moving = app.db.create_node(0, "Moving", NodeKind::Playlist, None)?;
            let first = app
                .db
                .create_node(folder, "First", NodeKind::Playlist, None)?;
            let second = app
                .db
                .create_node(folder, "Second", NodeKind::Playlist, None)?;
            app.db
                .conn
                .execute("UPDATE playlists SET seq=10 WHERE id=?1", [second])?;
            app.reload_playlists();
            let order = |nodes: &[crate::model::PlaylistNode]| {
                nodes
                    .iter()
                    .map(|node| (node.id, node.parent, node.seq))
                    .collect::<Vec<_>>()
            };
            let before = order(&app.nodes);

            // Reject the final renumbering only after the move and sibling shifts have happened.
            app.db.conn.execute_batch(&format!(
                "CREATE TEMP TRIGGER reject_order BEFORE UPDATE OF seq ON playlists
                 WHEN OLD.id={second} AND NEW.seq=2 BEGIN SELECT RAISE(ABORT, 'test order rejection'); END;",
            ))?;
            app.drop_node(moving, first, -1);
            assert!(app.db.conn.is_autocommit());
            assert_eq!(order(&app.db.playlists()?), before);
            assert_eq!(order(&app.nodes), before);
            assert!(app.toasts.last().is_some_and(|toast| toast.error && toast.text.contains("test order rejection")));

            // The context menu uses the same checked move and cannot partially reorder siblings.
            assert!(!app.move_playlist_node(moving, folder, 0));
            assert!(app.db.conn.is_autocommit());
            assert_eq!(order(&app.db.playlists()?), before);
            assert_eq!(order(&app.nodes), before);

            app.db.conn.execute_batch("DROP TRIGGER reject_order")?;
            app.drop_node(moving, first, -1);
            assert_eq!(order(&app.db.playlists()?), order(&app.nodes));
            assert_eq!(
                app.node(moving).map(|node| (node.parent, node.seq)),
                Some((folder, 0))
            );
            assert_eq!(app.node(first).map(|node| node.seq), Some(1));
            assert_eq!(app.node(second).map(|node| node.seq), Some(2));

            let nested = app.db.create_node(folder, "Nested", NodeKind::Folder, None)?;
            app.reload_playlists();
            let before = order(&app.nodes);
            assert!(!app.move_playlist_node(folder, nested, 0));
            assert_eq!(order(&app.db.playlists()?), before);
            assert_eq!(order(&app.nodes), before);
            assert!(app.toasts.last().is_some_and(|toast| toast.error && toast.text.contains("itself")));
            Ok(())
        },
    )
}
