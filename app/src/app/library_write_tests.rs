use super::{hot_cue_persistence_tests::isolated, App, NodeKind, Track};

#[test]
fn censor_insert_and_clear_change_the_audio_only_after_a_successful_write() -> anyhow::Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::censor_insert_and_clear_change_the_audio_only_after_a_successful_write"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let id = app.db.insert_track(&Track {
                path: dir.join("censor.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            app.deck.track = Some(id);
            app.prefs.quantize = false;
            let audio = std::sync::Arc::new(crate::audio::Decoded {
                sr: 8000,
                samples: vec![0.0; 16000],
                raw_frames: 8000,
                damaged: 0,
                truncated: false,
            });
            app.deck.audio = Some(audio.clone());
            app.player.state.lock().audio = Some(audio);
            app.censor_load();
            app.censor_in();
            app.player.state.lock().pos = 4000.0;
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER reject_region BEFORE INSERT ON active_censor
                 BEGIN SELECT RAISE(ABORT, 'region refused'); END;",
            )?;
            assert!(!app.censor_out());
            assert!(app.player.state.lock().pads.censor.regions.is_empty());
            assert!(app
                .toasts
                .last()
                .is_some_and(|t| t.error && t.text.contains("region refused")));
            app.db.conn.execute_batch("DROP TRIGGER reject_region")?;
            assert!(app.censor_out(), "the original IN point is still available");
            assert_eq!(app.player.state.lock().pads.censor.regions.len(), 1);
            app.player.state.lock().pos = 2000.0;
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER protect_region BEFORE DELETE ON active_censor
                 BEGIN SELECT RAISE(ABORT, 'delete refused'); END;",
            )?;
            assert!(!app.censor_clear());
            assert_eq!(app.player.state.lock().pads.censor.regions.len(), 1);
            app.db.conn.execute_batch("DROP TRIGGER protect_region")?;
            assert!(app.censor_clear());
            app.censor_load();
            assert!(app.player.state.lock().pads.censor.regions.is_empty());
            Ok(())
        },
    )
}

#[test]
fn playlist_reorder_and_paste_do_not_publish_a_failed_edit() -> anyhow::Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::playlist_reorder_and_paste_do_not_publish_a_failed_edit"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let a = app.db.insert_track(&Track {
                path: dir.join("one.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            let b = app.db.insert_track(&Track {
                path: dir.join("two.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            let pl = app.db.create_playlist_with_tracks(0, "Set", &[a, b])?;
            assert!(app.reload_all());
            app.view = super::View::Playlist(pl);
            app.prefs.sort_col = super::Col::Title;
            app.list = vec![b, a];
            app.list_dirty = false;
            app.ext.clipboard = vec![a, b];
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER reject_edit BEFORE INSERT ON playlist_tracks
                 WHEN NEW.seq=1 BEGIN SELECT RAISE(ABORT, 'write refused'); END;",
            )?;
            assert!(!app.renumber_track_order(pl));
            assert_eq!(app.prefs.sort_col, super::Col::Title);
            app.paste_tracks();
            assert_eq!(app.node_counts[&pl], 2);
            assert_eq!(app.db.playlist_tracks(pl)?, [a, b]);
            assert!(app
                .toasts
                .last()
                .is_some_and(|t| t.error && t.text.contains("write refused")));
            app.db.conn.execute_batch("DROP TRIGGER reject_edit")?;
            assert!(app.renumber_track_order(pl));
            assert_eq!(app.prefs.sort_col, super::Col::Num);
            app.paste_tracks();
            assert_eq!(app.db.playlist_tracks(pl)?, [b, a, a, b]);
            assert_eq!(app.node_counts[&pl], 4);
            Ok(())
        },
    )
}

#[test]
fn browser_import_rolls_back_the_whole_tree_and_new_xml_tracks() -> anyhow::Result<()> {
    use crate::importer::{XmlLibrary, XmlTrack};
    use crate::itunes::{SourceLib, SrcNode};
    use crate::library_ext::SRC_RBXML;

    isolated(
        concat!(
            module_path!(),
            "::browser_import_rolls_back_the_whole_tree_and_new_xml_tracks"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            app.prefs.auto_analysis = false;
            let path = dir.join("track.wav").to_string_lossy().into_owned();
            let track = XmlTrack {
                xml_id: "1".into(),
                track: Track {
                    path: path.clone(),
                    ..Default::default()
                },
                grid: None,
                cues: vec![],
                extra: Default::default(),
            };
            let set = SrcNode {
                name: "Set".into(),
                tracks: vec![0],
                ..Default::default()
            };
            let source = SourceLib {
                nodes: vec![SrcNode {
                    name: "From XML".into(),
                    folder: true,
                    children: vec![
                        set,
                        SrcNode {
                            name: "Set".into(),
                            tracks: vec![0, 0],
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }],
                xml: Some(XmlLibrary {
                    tracks: vec![track],
                    playlists: vec![],
                    warnings: vec![],
                }),
                ..Default::default()
            };
            app.ext.sources[usize::from(SRC_RBXML)].replace_library(Some(source));
            let before = app.db.playlists()?.len();
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER reject_second BEFORE INSERT ON playlist_tracks
                 WHEN NEW.seq=1 BEGIN SELECT RAISE(ABORT, 'playlist refused'); END;",
            )?;
            assert!(app.source_import_node(SRC_RBXML, "0").is_none());
            assert_eq!(app.db.track_by_path_checked(&path)?, None);
            assert_eq!(app.db.playlists()?.len(), before);
            assert!(app.db.conn.is_autocommit());
            assert!(app
                .toasts
                .last()
                .is_some_and(|t| t.error && t.text.contains("playlist refused")));
            app.db.conn.execute_batch("DROP TRIGGER reject_second")?;
            let folder = app
                .source_import_node(SRC_RBXML, "0")
                .expect("retry import");
            let song = app.db.track_by_path_checked(&path)?.unwrap();
            let sets: Vec<_> = app
                .nodes
                .iter()
                .filter(|node| node.parent == folder)
                .collect();
            assert_eq!(sets.len(), 2);
            assert_eq!(sets[0].name, "Set");
            assert_eq!(sets[1].name, "Set (2)");
            assert_eq!(app.db.playlist_tracks(sets[0].id)?, [song]);
            assert_eq!(app.db.playlist_tracks(sets[1].id)?, [song, song]);
            Ok(())
        },
    )
}

#[test]
fn browser_xml_load_respects_protection_and_never_schedules_a_file_import() -> anyhow::Result<()> {
    use crate::library_ext::SRC_RBXML;

    isolated(
        concat!(
            module_path!(),
            "::browser_xml_load_respects_protection_and_never_schedules_a_file_import"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            app.prefs.auto_analysis = false;
            let path = dir.join("from-xml.wav").to_string_lossy().into_owned();
            let mut xml = crate::importer::parse_rekordbox_xml(
                r#"<DJ_PLAYLISTS><COLLECTION Entries="1"><TRACK TrackID="1" Location="from-xml.wav"/></COLLECTION></DJ_PLAYLISTS>"#,
            )?;
            xml.tracks[0].track.path = path.clone();
            let source = crate::itunes::from_rekordbox_xml(xml, "");
            app.ext.sources[usize::from(SRC_RBXML)].replace_library(Some(source));
            app.prefs.rb.library_protection = true;
            assert!(app.source_import_tracks(SRC_RBXML, &[0]).is_empty());
            assert_eq!(app.source_track_for_load(SRC_RBXML, 0), None);
            assert!(app
                .toasts
                .last()
                .is_some_and(|t| t.error && t.text.contains("Library Protection")));
            assert_eq!(app.db.track_by_path_checked(&path)?, None);
            assert!(app.load_after_import.is_none() && app.importing.is_none());

            app.prefs.rb.library_protection = false;
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER reject_source BEFORE INSERT ON tracks
                 BEGIN SELECT RAISE(ABORT, 'source refused'); END;",
            )?;
            app.load_after_import = Some("previous.wav".into());
            assert_eq!(app.source_track_for_load(SRC_RBXML, 0), None);
            assert!(app
                .toasts
                .last()
                .is_some_and(|t| t.error && t.text.contains("source refused")));
            assert_eq!(app.db.track_by_path_checked(&path)?, None);
            assert!(app.db.conn.is_autocommit());
            assert_eq!(app.load_after_import.as_deref(), Some("previous.wav"));

            app.db.conn.execute_batch("DROP TRIGGER reject_source")?;
            let id = app
                .source_track_for_load(SRC_RBXML, 0)
                .expect("retry imports the XML track");
            assert_eq!(app.db.track_by_path_checked(&path)?, Some(id));
            app.prefs.rb.library_protection = true;
            assert_eq!(app.source_track_for_load(SRC_RBXML, 0), Some(id));
            assert_eq!(app.load_after_import.as_deref(), Some("previous.wav"));
            assert!(app.importing.is_none());
            Ok(())
        },
    )
}

#[test]
fn browser_file_load_only_follows_an_accepted_import() -> anyhow::Result<()> {
    use crate::itunes::{SourceLib, SrcTrack};
    use crate::library_ext::SRC_ITUNES;

    isolated(
        concat!(
            module_path!(),
            "::browser_file_load_only_follows_an_accepted_import"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let path = dir.join("from-itunes.wav").to_string_lossy().into_owned();
            app.ext.sources[usize::from(SRC_ITUNES)].replace_library(Some(SourceLib {
                tracks: vec![
                    SrcTrack {
                        path: path.clone(),
                        ..Default::default()
                    },
                    SrcTrack::default(),
                ],
                ..Default::default()
            }));
            let (_tx, current) = crossbeam_channel::unbounded();
            app.importing = Some(current.clone());
            app.load_after_import = Some("previous.wav".into());
            app.prefs.rb.library_protection = true;
            assert_eq!(app.source_track_for_load(SRC_ITUNES, 0), None);
            assert!(app
                .toasts
                .last()
                .is_some_and(|t| t.error && t.text.contains("Library Protection")));
            app.prefs.rb.library_protection = false;
            assert_eq!(app.source_track_for_load(SRC_ITUNES, 1), None);
            // Shadow the collection on this connection to simulate a failed lookup.
            app.db
                .conn
                .execute_batch("CREATE TEMP TABLE tracks (unreadable)")?;
            assert_eq!(app.source_track_for_load(SRC_ITUNES, 0), None);
            assert!(app
                .toasts
                .last()
                .is_some_and(|t| t.error && t.text.contains("Could not look up")));
            app.db.conn.execute_batch("DROP TABLE temp.tracks")?;
            assert!(app
                .importing
                .as_ref()
                .is_some_and(|rx| rx.same_channel(&current)));
            assert_eq!(app.load_after_import.as_deref(), Some("previous.wav"));

            app.importing = None;
            app.load_after_import = None;
            assert_eq!(app.source_track_for_load(SRC_ITUNES, 0), None);
            assert_eq!(app.load_after_import.as_deref(), Some(path.as_str()));
            let worker = app.importing.as_ref().expect("file import started");
            let timeout = std::time::Duration::from_secs(5);
            assert_eq!(
                worker.recv_timeout(timeout)?.expect("file import").path,
                path
            );
            assert!(worker.recv_timeout(timeout)?.is_none());
            Ok(())
        },
    )
}

#[test]
fn removed_tracks_reuse_the_snapshot_until_a_library_change() -> anyhow::Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::removed_tracks_reuse_the_snapshot_until_a_library_change"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let first = app.db.insert_track(&Track {
                path: dir.join("one.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            let second = app.db.insert_track(&Track {
                path: dir.join("two.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            assert!(app.reload_all());
            app.remove_from_collection(&[first]);
            app.dialogs.trash = Some(Default::default());
            let initial = app.removed_tracks_snapshot().unwrap();
            assert_eq!(initial.len(), 1);
            app.dialogs.trash.as_mut().unwrap().insert(initial[0].0);
            app.dialogs.forget_armed = true;
            // A later read would fail. Repainting must use the same rows.
            app.db
                .conn
                .execute_batch("CREATE TEMP TABLE trash(unrelated INTEGER)")?;
            assert!(app.db.trash_list().is_err());
            for _ in 0..120 {
                let rows = app.removed_tracks_snapshot().unwrap();
                assert!(std::sync::Arc::ptr_eq(&initial, &rows));
            }
            app.db.conn.execute_batch("DROP TABLE temp.trash")?;
            app.remove_from_collection(&[second]);
            assert!(!app.dialogs.forget_armed);
            assert!(app.dialogs.trash.as_ref().unwrap().is_empty());
            assert_eq!(app.removed_tracks_snapshot().unwrap().len(), 2);
            app.restore_removed(&[initial[0].0]);
            let after = app.removed_tracks_snapshot().unwrap();
            assert_eq!(after.len(), 1);
            assert_ne!(after[0].0, initial[0].0);
            Ok(())
        },
    )
}

#[test]
fn save_as_playlist_reports_failures_without_leaving_an_empty_node() -> anyhow::Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::save_as_playlist_reports_failures_without_leaving_an_empty_node"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let a = app.db.insert_track(&Track {
                path: dir.join("first.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            let b = app.db.insert_track(&Track {
                path: dir.join("next.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            let history = app.db.history_for_date("2026-01-01")?;
            for track in [a, b, a] {
                app.db.history_add(history, track, 1)?;
            }
            app.ext.histories = app.db.histories()?;
            app.ext.tag_list = vec![b, a];
            app.mixx.automix.list = vec![a, b, b];
            let before = app.db.playlists()?.len();
            let messages = app.toasts.len();
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER reject_second BEFORE INSERT ON playlist_tracks
                 WHEN NEW.seq=1 BEGIN SELECT RAISE(ABORT, 'second track rejected'); END;",
            )?;
            assert!(app.tag_list_save_as_playlist().is_none());
            assert!(app.dialogs.rename.is_none());
            assert!(app.history_save_as_playlist(history).is_none());
            assert!(app.automix_save_as_playlist().is_none());
            assert!(app.db.conn.is_autocommit());
            assert_eq!(app.nodes.len(), before);
            assert_eq!(app.toasts.len(), messages + 3);
            assert!(app.toasts[messages..]
                .iter()
                .all(|toast| toast.error && toast.text.contains("second track rejected")));
            let reopened = crate::db::Db::open(&crate::db::data_dir().join("library.db"))?;
            assert_eq!(reopened.playlists()?.len(), before);
            app.db.conn.execute_batch("DROP TRIGGER reject_second")?;

            // A busy writer must not leave the browser in rename mode either.
            reopened.conn.execute_batch("BEGIN IMMEDIATE")?;
            assert!(app.tag_list_save_as_playlist().is_none());
            assert!(app.dialogs.rename.is_none());
            assert!(app
                .toasts
                .last()
                .is_some_and(|t| t.error && t.text.contains("busy")));
            reopened.conn.execute_batch("ROLLBACK")?;
            app.prefs.rb.library_protection = true;
            assert!(app.tag_list_save_as_playlist().is_none());
            assert_eq!(reopened.playlists()?.len(), before);
            app.prefs.rb.library_protection = false;
            let tags = app.tag_list_save_as_playlist().expect("retry tag list");
            assert_eq!(app.dialogs.rename.as_ref().map(|(id, _)| *id), Some(tags));
            let saved = app
                .history_save_as_playlist(history)
                .expect("retry history");
            let mix = app.automix_save_as_playlist().expect("retry automix");
            assert_eq!(reopened.playlist_tracks(tags)?, [b, a]);
            assert_eq!(reopened.playlist_tracks(saved)?, [a, b, a]);
            assert_eq!(reopened.playlist_tracks(mix)?, [a, b, b]);
            assert_eq!(reopened.playlists()?.len(), before + 3);
            Ok(())
        },
    )
}

#[test]
fn new_selection_and_device_history_roll_back_and_retry_in_order() -> anyhow::Result<()> {
    use crate::export::usb::{DevHistory, DevTrack, DeviceLibrary};

    isolated(
        concat!(
            module_path!(),
            "::new_selection_and_device_history_roll_back_and_retry_in_order"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let source = dir.join("first.wav").to_string_lossy().into_owned();
            let id = app.db.insert_track(&Track {
                path: source.clone(),
                ..Default::default()
            })?;
            let mut lib = DeviceLibrary::default();
            lib.tracks.insert(
                1,
                DevTrack {
                    id: 1,
                    source,
                    ..Default::default()
                },
            );
            lib.histories.push(DevHistory {
                id: 7,
                name: "Saturday".into(),
                entries: vec![1, 1],
            });
            app.devices.push(super::DeviceInfo {
                root: "fixture".into(),
                name: "USB".into(),
                fs: String::new(),
                layout: None,
                lib: Some(lib),
                write_blocker: None,
                total: None,
                free: None,
            });
            let before = app.db.playlists()?.len();
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER reject_repeat BEFORE INSERT ON playlist_tracks
                 WHEN NEW.seq=1 BEGIN SELECT RAISE(ABORT, 'repeat rejected'); END;",
            )?;
            assert!(app.create_playlist_for_selection(0, &[]).is_none());
            assert!(app.create_playlist_for_selection(0, &[id, id]).is_none());
            assert!(app.dialogs.rename.is_none());
            assert!(app.import_device_history("fixture", 7).is_none());
            assert_eq!(app.db.playlists()?.len(), before, "no empty folder or list");
            assert!(app.db.conn.is_autocommit());
            app.db.conn.execute_batch("DROP TRIGGER reject_repeat")?;
            assert!(app
                .create_playlist_for_selection(0, &vec![id; 10_001])
                .is_none());
            assert_eq!(app.db.playlists()?.len(), before);
            let new = app
                .create_playlist_for_selection(0, &[id, id])
                .expect("retry selection");
            assert_eq!(app.dialogs.rename.as_ref().map(|(pl, _)| *pl), Some(new));
            assert_eq!(app.db.playlist_tracks(new)?, [id, id]);
            let history = app
                .import_device_history("fixture", 7)
                .expect("retry device import");
            assert_eq!(app.db.playlist_tracks(history)?, [id, id]);
            assert_eq!(app.db.playlists()?.len(), before + 3);
            Ok(())
        },
    )
}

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

            // An invalid track ID must leave the existing playlist intact.
            app.add_to_playlist_selection(playlist, &[i64::MAX], false);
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
fn manual_playlist_changes_refresh_only_the_destination_badge() -> anyhow::Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::manual_playlist_changes_refresh_only_the_destination_badge"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let track = app.db.insert_track(&Track {
                path: dir.join("track.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            let set = app.db.create_node(0, "Edited", NodeKind::Playlist, None)?;
            let other = app.db.create_node(0, "Other", NodeKind::Playlist, None)?;
            app.db.set_playlist_tracks(other, &[track])?;
            app.reload_playlists();
            let menu = app.menu_playlists_signature;
            app.db.set_playlist_tracks(other, &[track, track])?;
            app.list_dirty = false;
            app.add_to_playlist_selection(set, &[track], false);
            assert_eq!(app.node_counts[&set], 1);
            assert_eq!(
                app.node_counts[&other], 1,
                "no all-playlist recount on append"
            );
            assert_eq!(app.menu_playlists_signature, menu);
            assert!(app.list_dirty);
            app.list_dirty = false;
            app.remove_from_playlist(set, &[track].into());
            assert_eq!(app.node_counts[&set], 0);
            assert_eq!(
                app.node_counts[&other], 1,
                "no all-playlist recount on removal"
            );
            assert_eq!(app.menu_playlists_signature, menu);
            assert!(app.list_dirty);
            app.reload_playlists();
            assert_eq!(app.node_counts[&other], 2);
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
            assert!(app
                .toasts
                .last()
                .is_some_and(|toast| toast.error && toast.text.contains("test order rejection")));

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

            let nested = app
                .db
                .create_node(folder, "Nested", NodeKind::Folder, None)?;
            app.reload_playlists();
            let before = order(&app.nodes);
            assert!(!app.move_playlist_node(folder, nested, 0));
            assert_eq!(order(&app.db.playlists()?), before);
            assert_eq!(order(&app.nodes), before);
            assert!(app
                .toasts
                .last()
                .is_some_and(|toast| toast.error && toast.text.contains("itself")));
            Ok(())
        },
    )
}

#[test]
fn xml_import_rolls_back_a_late_playlist_failure_and_can_be_retried() -> anyhow::Result<()> {
    fn complete(app: &mut App, path: &std::path::Path) -> anyhow::Result<()> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let before: u32 = app
            .db
            .conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
        app.import_xml(path);
        assert!(app.rb_job.is_some());
        assert!(app.library_write_pause.is_some());
        assert_eq!(
            app.db
                .conn
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, u32>(0))?,
            0
        );
        while app.rb_job.is_some() {
            anyhow::ensure!(
                std::time::Instant::now() < deadline,
                "XML import did not finish"
            );
            app.poll_rekordbox_sync();
            std::thread::yield_now();
        }
        assert!(app.library_write_pause.is_none());
        assert_eq!(
            app.db
                .conn
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, u32>(0))?,
            before
        );
        Ok(())
    }
    isolated(
        concat!(
            module_path!(),
            "::xml_import_rolls_back_a_late_playlist_failure_and_can_be_retried"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            app.prefs.auto_analysis = false;
            let path = dir.join("collection.xml");
            std::fs::write(
                &path,
                r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
<COLLECTION Entries="1"><TRACK TrackID="7" Name="Imported" Location="file://localhost/music/fault-injection-fixture.wav"/></COLLECTION>
<PLAYLISTS><NODE Type="0" Name="ROOT" Count="1"><NODE Name="Set" Type="1" KeyType="0" Entries="1"><TRACK Key="7"/></NODE></NODE></PLAYLISTS>
</DJ_PLAYLISTS>"#,
            )?;
            app.db.conn.execute_batch(
                "CREATE TRIGGER reject_xml_entry BEFORE INSERT ON playlist_tracks
                 BEGIN SELECT RAISE(ABORT, 'test XML playlist rejection'); END;",
            )?;
            let track_count = app.tracks.len();
            let node_count = app.nodes.len();
            complete(&mut app, &path)?;
            assert_eq!(app.tracks.len(), track_count);
            assert_eq!(app.db.playlists()?.len(), node_count);
            assert_eq!(
                app.db
                    .track_by_path_checked("/music/fault-injection-fixture.wav")?,
                None
            );
            assert!(app.db.conn.is_autocommit());
            assert!(app.toasts.last().is_some_and(
                |toast| toast.error && toast.text.contains("test XML playlist rejection")
            ));

            app.db.conn.execute_batch("DROP TRIGGER reject_xml_entry")?;
            complete(&mut app, &path)?;
            let track = app
                .db
                .track_by_path_checked("/music/fault-injection-fixture.wav")?
                .unwrap();
            let playlists = app.db.playlists()?;
            let root = playlists
                .iter()
                .find(|node| node.name == "Imported collection")
                .unwrap();
            let set = playlists
                .iter()
                .find(|node| node.parent == root.id && node.name == "Set")
                .unwrap();
            assert_eq!(app.db.playlist_tracks(set.id)?, [track]);
            assert!(app.db.conn.is_autocommit());
            Ok(())
        },
    )
}

#[test]
fn collection_removal_keeps_the_library_and_sync_exclusions_atomic() -> anyhow::Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::collection_removal_keeps_the_library_and_sync_exclusions_atomic"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let first = app.db.insert_track(&Track {
                path: dir.join("first.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            let second = app.db.insert_track(&Track {
                path: dir.join("second.wav").to_string_lossy().into_owned(),
                ..Default::default()
            })?;
            assert!(app.reload_all());
            app.db.conn.execute_batch(&format!(
                "CREATE TEMP TRIGGER reject_remove BEFORE DELETE ON tracks
                 WHEN OLD.id={second} BEGIN SELECT RAISE(ABORT, 'test second track rejection'); END;",
            ))?;
            app.remove_from_collection(&[first, second]);
            assert!(app.db.conn.is_autocommit());
            assert_eq!(app.db.setting_checked("rb_removed_paths")?, None);
            assert!(app.db.trash_list()?.is_empty());
            assert!(app.db.track(first).is_some() && app.db.track(second).is_some());
            assert!(app.track(first).is_some() && app.track(second).is_some());
            assert!(app.toasts.last().is_some_and(
                |toast| toast.error && toast.text.contains("test second track rejection")
            ));

            app.db.conn.execute_batch("DROP TRIGGER reject_remove")?;
            app.remove_from_collection(&[first, second]);
            assert!(app.db.conn.is_autocommit());
            assert_eq!(app.db.trash_list()?.len(), 2);
            assert!(app.db.track(first).is_none() && app.db.track(second).is_none());
            assert!(app.db.setting_checked("rb_removed_paths")?.is_some());
            Ok(())
        },
    )
}

#[test]
fn rejected_track_updates_restore_the_visible_row_without_an_undo_entry() -> anyhow::Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::rejected_track_updates_restore_the_visible_row_without_an_undo_entry"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            let id = app.db.insert_track(&Track {
                path: dir.join("track.wav").to_string_lossy().into_owned(),
                title: "Persisted".into(),
                ..Default::default()
            })?;
            assert!(app.reload_all());
            let undo = app.undo.len();
            app.db.conn.execute_batch(
            "CREATE TEMP TRIGGER refuse_update BEFORE UPDATE ON tracks BEGIN SELECT RAISE(IGNORE); END;",
        )?;
            app.track_mut(id).unwrap().title = "Ignored edit".into();
            app.save_track(id);
            assert_eq!(app.track(id).unwrap().title, "Persisted");
            assert_eq!(app.undo.len(), undo);
            assert!(crate::db::take_write_error().is_some_and(|e| e.contains("did not save track")));
            app.db.conn.execute_batch("DROP TRIGGER refuse_update;
            CREATE TEMP TRIGGER abort_update BEFORE UPDATE ON tracks BEGIN SELECT RAISE(ABORT,'write failed'); END;")?;
            app.analysis_previous_status.insert(id, 0);
            let track = app.track_mut(id).unwrap();
            track.analyzed = 3;
            track.rating = 5;
            app.save_track_quiet(id);
            assert_eq!(app.track(id).unwrap().analyzed, 3);
            assert_eq!(
                app.track(id).unwrap().rating,
                app.db.track_checked(id)?.unwrap().rating
            );
            app.db.conn.execute_batch("DROP TRIGGER abort_update")?;
            app.track_mut(id).unwrap().title = "Saved edit".into();
            app.save_track(id);
            assert_eq!(app.undo.len(), undo + 1);
            let saved = app.db.track_checked(id)?.unwrap();
            assert_eq!(saved.title, "Saved edit");
            assert_eq!(saved.analyzed, 0);
            Ok(())
        },
    )
}
