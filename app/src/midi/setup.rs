//! Resolve controller mappings when an input connects. Active decks keep their current routing.
use super::{Hub, MidiPrefs};
use crate::midi_csv;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct AutoSetup {
    pub(super) folder: Option<PathBuf>,
    pub(super) use_builtin: bool,
}

impl Hub {
    pub(crate) fn set_auto_setup(&self, prefs: &MidiPrefs) {
        *self.setup.lock() = AutoSetup {
            folder: prefs.mapping_folder.clone(),
            use_builtin: prefs.auto_profile,
        };
    }
}

/// The selected folder is protected from writes. A directory above the Learn
/// folder would inadvertently protect the application's own destination.
pub(crate) fn check_folder_choice(folder: &Path, user_dir: &Path) -> io::Result<PathBuf> {
    let folder = folder.canonicalize()?;
    if !folder.is_dir() {
        return Err(io::Error::other(
            "Choose a folder containing .midi.csv files.",
        ));
    }
    let existing = user_dir
        .ancestors()
        .find(|p| p.exists())
        .ok_or_else(|| io::Error::other("Cannot resolve the recordbox MIDI Learn folder."))?;
    let local = existing
        .canonicalize()?
        .join(user_dir.strip_prefix(existing).map_err(io::Error::other)?);
    if local.starts_with(&folder) || folder.starts_with(&local) {
        return Err(io::Error::other(
            "Choose a source folder separate from the recordbox MIDI Learn folder.",
        ));
    }
    Ok(folder)
}

pub(crate) struct FolderEntry {
    pub filename: String,
    pub description: String,
    pub usable: bool,
}

/// The inventory uses the connection loader's filename and header checks. Run it on
/// demand off the UI thread, including when no hardware is present.
pub(crate) fn inspect_folder(path: &Path) -> io::Result<Vec<FolderEntry>> {
    let mut rows = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let filename = entry.file_name().to_string_lossy().into_owned();
        let Some(target) = filename.get(..filename.len().saturating_sub(".midi.csv".len())) else {
            continue;
        };
        if !filename[target.len()..].eq_ignore_ascii_case(".midi.csv") || !entry.path().is_file() {
            continue;
        }
        let info =
            midi_csv::read_file(&entry.path()).and_then(|bytes| midi_csv::parse_mapping(&bytes));
        let (usable, description) = match info {
            Ok(csv) if midi_csv::factory_matches(target, &csv.device) => (
                true,
                format!("{} · {} mapping rows", csv.device, csv.rows().count()),
            ),
            Ok(csv) => (
                false,
                format!(
                    "Header identifies {}. Use the filename {}.",
                    csv.device,
                    midi_csv::mapping_name(&csv.device)
                ),
            ),
            Err(error) => (false, error.to_string()),
        };
        rows.push(FolderEntry {
            filename,
            description,
            usable,
        });
    }
    rows.sort_by(|a, b| a.filename.cmp(&b.filename));
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::PlayState;
    use parking_lot::Mutex;
    use std::fs;
    use std::sync::Arc;

    fn isolated_hub(local: &Path) -> Arc<Hub> {
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (mut hub, _) = Hub::new(decks, local.to_owned(), true);
        let h = Arc::get_mut(&mut hub).unwrap();
        h.factory_dirs.clear();
        h.native_user_dirs.clear();
        hub
    }

    fn play_map(model: &str, code: &str) -> String {
        format!("@file,1,{model}\nPlayPause,Play,Button,,{code},,,,,,,,,Fast;,\n")
    }

    #[test]
    fn all_bundled_profiles_match_only_the_primary_port_with_valid_message_tables() {
        let temp = tempfile::tempdir().unwrap();
        let hub = isolated_hub(&temp.path().join("owned"));
        hub.set_auto_setup(&MidiPrefs::default());
        for profile in midi_csv::TrialProfile::ALL {
            let model = profile.model();
            let port = format!("MIDIIN ({model})");
            let parsed = midi_csv::validate_import(&port, profile.csv()).unwrap();
            assert_eq!(parsed.device, model);
            let (map, source) = hub.load_map_source(&port);
            assert_eq!(source.builtin, Some(profile));
            assert!(
                map.rejected == 0 && map.live_inputs().count() > 10,
                "{model} · {} rejected",
                map.rejected
            );
            assert!(!map.outputs.is_empty(), "{model}");
            assert!(hub
                .load_map_source(&format!("MIDIIN2 ({model})"))
                .1
                .builtin
                .is_none());
        }
        assert!(!hub.user_dir.exists());
    }

    #[test]
    fn every_library_profile_loads_for_each_of_its_port_names() {
        let temp = tempfile::tempdir().unwrap();
        let hub = isolated_hub(&temp.path().join("owned"));
        hub.set_auto_setup(&MidiPrefs::default());
        let mut count = 0;
        for profile in midi_csv::TrialProfile::all()
            .filter(|p| matches!(p, midi_csv::TrialProfile::Library(_)))
        {
            count += 1;
            let model = profile.model();
            assert!(
                profile
                    .provenance()
                    .is_some_and(|(source, licence)| !source.is_empty() && !licence.is_empty()),
                "{model}"
            );
            for port in midi_csv::library_labels(profile) {
                assert_eq!(
                    midi_csv::trial_profile(port),
                    Some(profile),
                    "{model}: {port} selects another profile"
                );
                let wrapped = format!("MIDIIN ({port})");
                midi_csv::validate_import(&wrapped, profile.csv())
                    .unwrap_or_else(|e| panic!("{model}: {e}"));
                let (map, source) = hub.load_map_source(&wrapped);
                assert_eq!(source.builtin, Some(profile), "{model}");
                assert!(
                    map.rejected == 0 && map.live_inputs().count() >= 8,
                    "{model} · {} rejected, {} inputs",
                    map.rejected,
                    map.live_inputs().count()
                );
            }
        }
        assert!(count >= 50, "only {count} library profiles");
        assert!(!hub.user_dir.exists());
    }

    #[test]
    fn csv_import_export_survives_reconnect_without_overwriting_a_different_rmx_instance() {
        let root = tempfile::tempdir().unwrap();
        let hub = isolated_hub(&root.path().join("owned"));
        let second = isolated_hub(&root.path().join("reimport"));
        let plain = "Hercules DJ Console Rmx MIDI";
        let numbered = "2- Hercules DJ Console Rmx MIDI";
        let plain_map = play_map(plain, "900a");
        let numbered_map = play_map(numbered, "900b");
        hub.write_override(plain, plain_map.as_bytes()).unwrap();
        hub.write_override(numbered, numbered_map.as_bytes())
            .unwrap();

        let saved = root.path().join("renamed-map.csv");
        let export = hub.load_map(numbered).0.save_text();
        hub.export_file(numbered, &saved, export.as_bytes())
            .unwrap();
        let disk = midi_csv::read_file(&saved).unwrap();
        assert!(disk.starts_with(b"@file,1,2- Hercules DJ Console Rmx MIDI\r\n"));
        second.write_override(numbered, &disk).unwrap();
        assert_eq!(second.load_map(numbered).0.save_text(), export);

        assert!(hub.write_override(plain, &disk).is_err());
        assert!(hub.export_file(plain, &saved, &disk).is_err());
        assert_eq!(fs::read(&saved).unwrap(), disk);
        assert_eq!(
            fs::read(hub.user_file(plain)).unwrap(),
            plain_map.as_bytes()
        );
        assert_eq!(
            fs::read(hub.user_file(numbered)).unwrap(),
            numbered_map.as_bytes()
        );
    }

    #[test]
    fn folder_wins_over_installed_factory_and_local_learn_wins_over_both() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("pack");
        let installed = temp.path().join("installed");
        fs::create_dir(&folder).unwrap();
        fs::create_dir(&installed).unwrap();
        let mut hub = isolated_hub(&temp.path().join("owned"));
        Arc::get_mut(&mut hub).unwrap().factory_dirs = vec![installed.clone()];
        let model = "DDJ-400";
        let name = midi_csv::mapping_name(model);
        fs::write(installed.join(&name), play_map(model, "9045")).unwrap();
        fs::write(folder.join(&name), play_map(model, "9046")).unwrap();
        let mut prefs = MidiPrefs {
            mapping_folder: Some(folder.clone()),
            ..Default::default()
        };
        hub.set_auto_setup(&prefs);
        assert_eq!(
            hub.load_map_source(model).1.factory,
            Some(folder.join(&name))
        );
        let exported = hub.load_map(model).0.save_text();
        assert!(hub
            .export_file(model, &folder.join(&name), exported.as_bytes())
            .is_err());
        let learned = format!("@file,1,{model}\nCue,Cue,Button,,9046,,,,,,,,,Fast;,\n");
        hub.write_override(model, learned.as_bytes()).unwrap();
        let (map, source) = hub.load_map_source(model);
        assert!(source.user.is_some() && source.builtin.is_none());
        assert_eq!(
            map.live_inputs()
                .find(|v| v.e.code == 0x9046)
                .unwrap()
                .e
                .name,
            "Cue"
        );
        fs::write(folder.join(&name), play_map("Other", "9047")).unwrap();
        assert_eq!(
            hub.load_map_source(model).1.factory,
            Some(installed.join(&name))
        );
        fs::remove_file(installed.join(&name)).unwrap();
        assert_eq!(
            hub.load_map_source(model).1.builtin.map(|p| p.model()),
            Some(model)
        );
        prefs.mapping_folder = None;
        prefs.auto_profile = false;
        hub.set_auto_setup(&prefs);
        let (map, source) = hub.load_map_source(model);
        assert!(source.builtin.is_none() && source.factory.is_none());
        assert_eq!(map.live_inputs().count(), 1);
    }

    #[test]
    fn documented_ddj_generic_mode_can_try_and_restore_a_factory_map() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut hub = isolated_hub(&root.join("owned"));
        Arc::get_mut(&mut hub).unwrap().factory_dirs = vec![root.into()];
        for model in ["DDJ-200", "DDJ-400", "DDJ-800", "DDJ-1000"] {
            fs::write(
                root.join(midi_csv::mapping_name(model)),
                play_map(model, "9045"),
            )
            .unwrap();
            let (map, source) = hub.load_map_source(model);
            let dev = super::super::Device::mapped(model, model.into(), map, true, Some(source));
            hub.set_profile_trial(&dev, true);
            assert!(
                dev.profile_trial_active() && dev.map.lock().input_at(0x900b).is_some(),
                "{model}"
            );
            hub.set_profile_trial(&dev, false);
            assert_eq!(dev.map.lock().live_inputs().count(), 1);
            assert!(dev.map.lock().input_at(0x9045).is_some());
        }
    }

    #[test]
    fn readonly_source_keeps_the_local_learn_destination_writable() {
        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("owned/midi");
        let pack = temp.path().join("pack");
        fs::create_dir(&pack).unwrap();
        assert!(check_folder_choice(temp.path(), &local).is_err());
        assert_eq!(
            check_folder_choice(&pack, &local).unwrap(),
            pack.canonicalize().unwrap()
        );
        fs::create_dir_all(&local).unwrap();
        assert!(check_folder_choice(&local, &local).is_err());
    }

    #[test]
    fn offline_inventory_identifies_model_filename_header_mismatch_and_invalid_files() {
        let temp = tempfile::tempdir().unwrap();
        for (name, contents) in [
            ("DDJ-FLX4.midi.csv", play_map("DDJ-FLX4", "9011")),
            ("DDJ-800.midi.csv", play_map("DDJ-400", "9012")),
            ("DDJ-400.midi.csv", "@file,1,DDJ-400\nmalformed\n".into()),
            ("notes.txt", "not a mapping".into()),
        ] {
            fs::write(temp.path().join(name), contents).unwrap();
        }
        fs::create_dir(temp.path().join("Directory.midi.csv")).unwrap();
        let rows = inspect_folder(temp.path()).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows[0].description.contains("line 2") && !rows[0].usable);
        assert!(rows[1].description.contains("DDJ-400") && !rows[1].usable);
        assert!(rows[2].usable);
    }
}
