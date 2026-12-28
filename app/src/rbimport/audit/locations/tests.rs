use super::*;
use std::cell::Cell;

/// A fixed file table. Windows-host paths compare without case and slash
/// direction, as the Windows file system does. Paths the real probe refuses
/// (UNC shares, letters that are not ready local drives) go through the same
/// `after_refusal` and `drive_root` rules, so the table cannot answer
/// differently from the host: a letter not in `drives` is unused.
struct Fake {
    host: Host,
    files: HashMap<String, Lookup>,
    roots: HashMap<String, bool>,
    drives: HashMap<char, DriveState>,
    volumes: Vec<PathBuf>,
    cloud: Vec<PathBuf>,
    mapped: HashMap<String, PathBuf>,
    root_calls: Cell<usize>,
}

impl Fake {
    fn new(host: Host) -> Self {
        Self {
            host,
            files: HashMap::new(),
            roots: HashMap::new(),
            drives: HashMap::new(),
            volumes: vec![],
            cloud: vec![],
            mapped: HashMap::new(),
            root_calls: Cell::new(0),
        }
    }

    fn drive(mut self, letter: char, state: DriveState) -> Self {
        self.drives.insert(letter, state);
        self
    }

    fn drive_of(&self, key: &str) -> Option<DriveState> {
        match key.as_bytes() {
            [d, b':', ..] => Some(
                self.drives
                    .get(&(d.to_ascii_uppercase() as char))
                    .copied()
                    .unwrap_or(DriveState::Unused),
            ),
            _ => None,
        }
    }

    fn norm(&self, path: &Path) -> String {
        let s = path.to_string_lossy().replace('\\', "/");
        match self.host {
            Host::Windows => s.to_lowercase(),
            Host::Unix => s,
        }
    }

    fn file(mut self, path: &str, len: Option<u64>) -> Self {
        let key = self.norm(Path::new(path));
        self.files.insert(
            key,
            Lookup::File {
                len,
                online_only: false,
            },
        );
        self
    }

    fn placeholder(mut self, path: &str) -> Self {
        let key = self.norm(Path::new(path));
        self.files.insert(
            key,
            Lookup::File {
                len: None,
                online_only: true,
            },
        );
        self
    }

    fn root(mut self, path: &str, present: bool) -> Self {
        let key = self.norm(Path::new(path));
        self.roots.insert(key, present);
        self
    }
}

impl Probe for Fake {
    fn host(&self) -> Host {
        self.host
    }

    fn file(&self, path: &Path) -> Lookup {
        let key = self.norm(path);
        if let Some(found) = self.files.get(&key) {
            return *found;
        }
        match self.host {
            Host::Unix => Lookup::Absent,
            // The real probe refuses shares and every letter that is not a
            // ready local drive, then decides with `after_refusal`.
            Host::Windows => match self.drive_of(&key) {
                Some(DriveState::Local) => Lookup::Absent,
                drive => after_refusal(drive, None),
            },
        }
    }

    fn root(&self, path: &Path) -> Option<bool> {
        self.root_calls.set(self.root_calls.get() + 1);
        let key = self.norm(path);
        match self.host {
            Host::Windows => drive_root(self.drive_of(&key)),
            Host::Unix => self.roots.get(&key).copied(),
        }
    }

    fn volumes(&self) -> &[PathBuf] {
        &self.volumes
    }

    fn cloud_roots(&self) -> &[PathBuf] {
        &self.cloud
    }

    fn mapped(&self, path: &str, _original: &str, _size: u64) -> Option<PathBuf> {
        self.mapped.get(path).cloned()
    }
}

fn entry(id: &str, path: &str) -> Entry {
    Entry {
        id: id.into(),
        title: format!("Title {id}"),
        artist: "Artist".into(),
        path: path.into(),
        device: "1".into(),
        database: "100".into(),
        service: "0".into(),
        created: "2024-06-01 10:00:00.000 +00:00".into(),
        ..Entry::default()
    }
}

fn sized(mut e: Entry, size: u64) -> Entry {
    e.size = size;
    e
}

fn cloud(id: &str, path: &str, original: &str) -> Entry {
    let mut e = entry(id, path);
    e.service = "2".into();
    e.original = original.into();
    e
}

fn created(mut e: Entry, when: &str) -> Entry {
    e.created = when.into();
    e
}

fn row<'a>(audit: &'a Audit, id: &str) -> &'a Row {
    audit
        .rows
        .iter()
        .find(|r| r.entry.id == id)
        .unwrap_or_else(|| panic!("no row {id}"))
}

fn windows_library() -> (Vec<Entry>, Fake, HashSet<String>, Vec<Remap>) {
    let mut probe = Fake::new(Host::Windows)
        .file(r"C:\Music\a.mp3", Some(100))
        .file(r"E:\Sets\b.mp3", Some(200))
        .file(r"E:\Sets\c.mp3", Some(11))
        .file(r"C:\Mirror\F\Old\d.mp3", Some(0))
        .file(r"C:\NAS copy\House\e.mp3", Some(50))
        .file(r"C:\Music\g.mp3", Some(70))
        .file(r"C:\Users\Me\Dropbox\Album folder\Track.flac", Some(30))
        .placeholder(r"C:\Music\placeholder.mp3")
        .file(r"C:\Music\Sampler\noise.wav", Some(5))
        .drive('C', DriveState::Local)
        .drive('E', DriveState::Local);
    probe.volumes = vec![PathBuf::from(r"C:\"), PathBuf::from(r"E:\")];
    probe.cloud = vec![PathBuf::from(r"C:\Users\Me\Dropbox")];
    let mut capture = entry("19", r"C:\Music\capture.rbsc");
    capture.file_type = "64".into();
    let mut other = entry("3", r"C:\Users\Other\Music\x.mp3");
    other.device = "2".into();
    let entries = vec![
        created(
            sized(entry("1", "C:/Music/a.mp3"), 100),
            "2024-01-02 00:00:00.000 +00:00",
        ),
        entry("2", r"c:\music\gone.mp3"),
        other,
        sized(entry("4", r"D:\Sets\b.mp3"), 200),
        sized(entry("5", r"D:\Sets\c.mp3"), 10),
        entry("6", "/F:/Old/d.mp3"),
        sized(entry("7", r"\\NAS\Music\House\e.mp3"), 50),
        entry("8", r"\\NAS\Other\f.mp3"),
        entry("9", "/Users/dj/Music/f.mp3"),
        cloud(
            "10",
            "/contents_100/artist/album/g(2).mp3",
            r"C:\Music\g.mp3",
        ),
        created(
            cloud("11", "/contents_100/artist/album/a.mp3", r"c:\MUSIC\a.mp3"),
            "2023-05-01 00:00:00.000 +00:00",
        ),
        cloud("12", "/contents_100/x/y/lost.mp3", r"C:\Music\lost.mp3"),
        cloud(
            "13",
            "/Album folder/Track.flac",
            "C:/Users/Other/Team Dropbox/Me/Album folder/Track.flac",
        ),
        cloud(
            "14",
            "/Other album/Song.flac",
            "C:/Users/Other/Dropbox/Other album/Song.flac",
        ),
        entry("15", "/Contents/Loopmasters/UnknownAlbum/Demo Track 1.mp3"),
        entry("16", r"C:\Music\placeholder.mp3"),
        created(
            sized(entry("17", r"C:\Music\Sampler\noise.wav"), 5),
            "2024-01-01 00:00:00.000 +00:00",
        ),
        created(
            cloud(
                "18",
                "/contents_100/unknownartist/unknownalbum/noise(2).wav",
                r"C:\Music\Sampler\noise.wav",
            ),
            "2025-01-01 00:00:00.000 +00:00",
        ),
        capture,
        entry("20", r"C:\Music\dup.mp3"),
        entry("21", "c:/music/DUP.mp3"),
    ];
    let sampler = HashSet::from(["17".to_string(), "18".to_string()]);
    let remaps = vec![
        Remap::parse("F:", PathBuf::from(r"C:\Mirror\F")).unwrap(),
        Remap::parse(r"\\nas\music", PathBuf::from(r"C:\NAS copy")).unwrap(),
    ];
    (entries, probe, sampler, remaps)
}

#[test]
fn recorded_windows_spellings_share_one_key_and_posix_keeps_case() {
    let key = |s: &str| {
        RecordedPath::parse(s)
            .unwrap_or_else(|| panic!("{s}"))
            .key()
    };
    let drive = key(r"C:\Music\Café.mp3");
    for same in [
        "c:/MUSIC/Cafe\u{301}.MP3",
        "/C:/Music/Café.mp3",
        r"\\?\C:\Music\Café.mp3",
        "C:/Music//Café.mp3",
    ] {
        assert_eq!(key(same), drive, "{same}");
    }
    let share = key(r"\\NAS\Share\Straße.wav");
    assert_eq!(key("//nas/share/straße.wav"), share);
    assert_eq!(key(r"\\?\UNC\NAS\Share\Straße.wav"), share);
    assert_ne!(key("//NAS/Share/STRASSE.wav"), share);
    assert_ne!(key("/Music/C:/a.mp3"), key("C:/a.mp3"));
    assert_ne!(key("/Users/dj/A.mp3"), key("/Users/dj/a.mp3"));
    assert_eq!(key("/Users/dj/Cafe\u{301}.mp3"), key("/Users/dj/Café.mp3"));
    // A POSIX name may contain a backslash. It is not a separator there.
    assert_ne!(key(r"/Music/a\b.mp3"), key("/Music/a/b.mp3"));
    assert_eq!(key("D:"), key(r"d:\"));
    // A simple per-character fold, as NTFS: ß and ẞ stay apart, final and
    // medial sigma meet. NFC comes first, so the Kelvin sign is already K
    // (a canonical equivalent) and groups with k, unlike on NTFS.
    assert_ne!(key("C:/Straße.mp3"), key("C:/STRAẞE.mp3"));
    assert_eq!(key("C:/\u{212A}ick.mp3"), key("C:/kick.mp3"));
    assert_eq!(key("C:/ΟΔΟΣ.mp3"), key("C:/οδος.mp3"));
    assert_eq!(key("C:/οδοσ.mp3"), key("C:/οδος.mp3"));
    assert_eq!(key("C:/Été.mp3"), key("c:/été.MP3"));
    // `//Users/…` is a POSIX path with a doubled slash, not a share.
    assert_eq!(key("//Users/dj/a.mp3"), key("/Users/dj/a.mp3"));
    assert_eq!(key("//Volumes/USB/a.mp3"), key("/Volumes/USB/a.mp3"));
    assert_ne!(key("//NAS/Users/a.mp3"), key("/NAS/Users/a.mp3"));
    for refused in [
        "",
        "Music/a.mp3",
        "C:a.mp3",
        r"C:\Music\..\a.mp3",
        "/Music/./a.mp3",
        r"\\.\pipe\stream",
        r"\\?\Volume{1}\a.mp3",
        "//host",
        "D:/x/\u{0}.mp3",
    ] {
        assert!(RecordedPath::parse(refused).is_none(), "{refused:?}");
    }
}

#[test]
fn root_labels_name_the_drive_share_volume_or_account_folder() {
    let label = |s: &str| RecordedPath::parse(s).unwrap().root_label();
    assert_eq!(label(r"C:\Users\Old\Music\a.mp3"), r"C:\Users\Old");
    assert_eq!(label("d:/Sets/a.mp3"), "D:");
    assert_eq!(label(r"\\NAS\Music\a.mp3"), r"\\NAS\Music");
    assert_eq!(label("/Volumes/USB/a.mp3"), "/Volumes/USB");
    assert_eq!(label("/Users/dj/Music/a.mp3"), "/Users/dj");
    assert_eq!(label("/home/dj/a.mp3"), "/home/dj");
    assert_eq!(label("/srv/music/a.mp3"), "/srv");
    assert_eq!(label("/media/dj/USB/Music/a.mp3"), "/media/dj/USB");
    assert_eq!(label("/run/media/dj/USB/a.mp3"), "/run/media/dj/USB");
    assert_eq!(label("/mnt/disk/a.mp3"), "/mnt/disk");
    assert_eq!(label("//Users/dj/Music/a.mp3"), "/Users/dj");
}

#[test]
fn remaps_accept_drive_share_and_folder_roots_but_not_the_whole_file_system() -> Result<()> {
    for ok in [
        "D:",
        r"D:\",
        r"\\NAS\Music",
        "/Volumes/Old",
        "/Users/old/Music",
    ] {
        Remap::parse(ok, PathBuf::from("/tmp")).unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    for refused in ["", "/", "Music", r"D:\x\..\y", "//NAS"] {
        assert!(
            Remap::parse(refused, PathBuf::from("/tmp")).is_err(),
            "{refused}"
        );
    }
    // Parsing never touches the file system; the worker verifies the folder.
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    let ok = Remap::parse("D:", dir.clone())?;
    assert_eq!(ok.local, dir);
    ok.verify()?;
    let absent = Remap::parse("D:", dir.join("absent"))?;
    let error = absent.verify().unwrap_err().to_string();
    assert!(
        error.contains(text::REMAP_UNAVAILABLE) && error.contains("D:"),
        "{error}"
    );
    std::fs::write(dir.join("file"), b"x")?;
    assert!(Remap::parse("D:", dir.join("file"))?.verify().is_err());
    Ok(())
}

#[test]
fn a_size_match_under_two_roots_never_selects_the_first_copy() -> Result<()> {
    let sampler = HashSet::new();
    let mut probe = Fake::new(Host::Windows)
        .file(r"E:\Sets\mix.wav", Some(101))
        .file(r"F:\Sets\mix.wav", Some(101))
        .file(r"G:\Sets\mix.wav", Some(99));
    let target = sized(entry("1", r"D:\Sets\mix.wav"), 101);
    let mut foreign = target.clone();
    foreign.id = "2".into();
    foreign.device = "3".into();
    let remaps = [
        Remap::parse("D:", r"E:\".into())?,
        Remap::parse("D:", r"F:\".into())?,
    ];
    for choices in [remaps.clone(), [remaps[1].clone(), remaps[0].clone()]] {
        let cx = Context {
            remaps: &choices,
            ..own(&sampler)
        };
        let audit = classify(vec![target.clone(), foreign.clone()], &cx, &probe);
        assert_eq!(row(&audit, "1").class, Class::Unverified);
        assert_eq!(row(&audit, "2").class, Class::OtherComputer);
        for r in &audit.rows {
            assert!(r.ambiguous && r.found.is_none() && r.found_entry.is_none());
            assert!(r.search_text().contains("multiple matching paths"));
        }
        let csv = to_csv(&audit.rows);
        let mut lines = csv.split_terminator("\r\n");
        assert!(lines
            .next()
            .unwrap()
            .ends_with(",Multiple matching paths,Sampler match"));
        // Both rows must report the ambiguity and leave the Sampler evidence blank.
        assert_eq!(lines.filter(|line| line.ends_with(",yes,")).count(), 2);
        let json: serde_json::Value = serde_json::from_str(&to_json(&audit, &audit.rows)?)?;
        assert_eq!(json["rows"][0]["ambiguous"], true);
        assert!(json["rows"][0]["found"].is_null());
    }

    // Three ways to find E count once. G fails the size check.
    probe.volumes = vec![r"E:\".into(), r"G:\".into()];
    probe
        .mapped
        .insert(target.path.clone(), r"E:\Sets\mix.wav".into());
    let cx = Context {
        remaps: &remaps[..1],
        ..own(&sampler)
    };
    let single = classify(vec![target.clone()], &cx, &probe);
    assert_eq!(row(&single, "1").class, Class::Relocatable);
    assert!(!row(&single, "1").ambiguous);
    probe.volumes.push(r"F:\".into());
    let many = classify(vec![target.clone()], &cx, &probe);
    assert!(row(&many, "1").ambiguous);
    let exact = probe.file(r"D:\Sets\mix.wav", Some(101));
    let present = classify(vec![target], &cx, &exact);
    assert_eq!(row(&present, "1").class, Class::Present);
    assert!(!row(&present, "1").ambiguous);
    Ok(())
}

#[test]
fn cloud_candidates_preserve_service_identity_and_prefer_the_exact_original() {
    let sampler = HashSet::new();
    let cx = own(&sampler);
    let e = cloud("1", "/Sets/a.wav", "/Home/Dropbox/Sets/a.wav");
    let mut probe = Fake::new(Host::Unix)
        .file("/One/Sets/a.wav", Some(1))
        .file("/Two/Sets/a.wav", Some(1));
    probe.cloud = vec!["/One".into(), "/Two".into()];
    let audit = classify(vec![e.clone()], &cx, &probe);
    let r = row(&audit, "1");
    assert_eq!(r.class, Class::CloudLocalCopy);
    assert!(r.ambiguous && r.found.is_none());
    let exact = probe.file(&e.original, Some(1));
    let audit = classify(vec![e.clone()], &cx, &exact);
    let r = row(&audit, "1");
    assert_eq!(r.class, Class::CloudLocalCopy);
    assert_eq!(
        r.found.as_deref().map(Path::new),
        Some(Path::new(&e.original))
    );
    assert!(!r.ambiguous);
}

#[test]
fn date_only_twins_compare_valid_days_without_assuming_midnight() {
    let sampler = HashSet::new();
    let cx = own(&sampler);
    let probe = Fake::new(Host::Unix);
    let path = "/Music/mix.wav";
    let remote = |id, time| created(cloud(id, "/contents_100/mix.wav", path), time);
    let items = vec![
        created(entry("local", path), "2024-03-01"),
        remote("later", "2024-03-02"),
        remote("earlier", "2024-02-29"),
        remote("same", "2024-03-01"),
        remote("invalid", "2023-02-29"),
        remote("mixed", "2023-01-01T00:00:00Z"),
    ];
    let audit = classify(items, &cx, &probe);
    assert_eq!(audit.twins.pairs, 5);
    assert_eq!((audit.twins.cloud_older, audit.twins.local_older), (1, 1));
    assert_eq!(row(&audit, "local").twin.as_deref(), Some("mixed"));
}

#[test]
fn twin_ages_use_instants_across_offsets_and_leave_unknown_ages_uncounted() {
    let sampler = HashSet::new();
    let cx = own(&sampler);
    let probe = Fake::new(Host::Unix);
    let path = "/Music/mix.wav";
    let remote = |id, time| created(cloud(id, "/contents_100/mix.wav", path), time);
    let items = vec![
        created(entry("later", path), "2024-01-01 00:15:00.000 +00:00"),
        created(entry("first", path), "2024-01-01 01:00:00.000 +02:00"),
        remote("newer", "2023-12-31T23:30:00Z"),
        remote("older", "2024-01-01 02:00:00.000 +04:00"),
        remote("tie", "2023-12-31T23:00:00Z"),
        remote("unknown", "invalid"),
        remote("unzoned", "2023-12-31 21:00:00"),
    ];
    let audit = classify(items, &cx, &probe);
    assert_eq!(audit.twins.pairs, 5);
    assert_eq!((audit.twins.cloud_older, audit.twins.local_older), (1, 1));
    assert_eq!(row(&audit, "older").twin.as_deref(), Some("first"));
    assert_eq!(row(&audit, "first").twin.as_deref(), Some("older"));
    assert_eq!(row(&audit, "unknown").class, Class::CloudTwin);
}

#[test]
fn a_windows_library_gets_every_class_and_flag() {
    let (entries, probe, sampler, remaps) = windows_library();
    let cx = Context {
        dbid: Some("100"),
        device: Some("1"),
        sampler_slots: &sampler,
        remaps: &remaps,
    };
    let audit = classify(entries, &cx, &probe);
    let class = |id: &str| row(&audit, id).class;
    for (id, expected) in [
        ("1", Class::Present),
        ("16", Class::Present),
        ("17", Class::Present),
        ("4", Class::Relocatable),
        ("6", Class::Relocatable),
        ("7", Class::Relocatable),
        ("2", Class::Missing),
        ("5", Class::Missing),
        ("19", Class::Missing),
        ("20", Class::Missing),
        ("21", Class::Missing),
        ("3", Class::OtherComputer),
        ("8", Class::Unverified),
        ("9", Class::Unverified),
        ("11", Class::CloudTwin),
        ("18", Class::CloudTwin),
        ("10", Class::CloudLocalCopy),
        ("13", Class::CloudLocalCopy),
        ("12", Class::CloudOnly),
        ("14", Class::CloudOnly),
        ("15", Class::Bundled),
    ] {
        assert_eq!(class(id), expected, "entry {id}");
    }
    let counts: Vec<_> = Class::ALL.iter().map(|&c| audit.count(c)).collect();
    assert_eq!(counts, [3, 3, 5, 1, 2, 2, 2, 2, 1]);
    assert_eq!(audit.rows.len(), 21);

    let found = |id: &str| row(&audit, id).found.clone();
    assert_eq!(found("4").as_deref(), Some(r"E:\Sets\b.mp3"));
    assert_eq!(found("5"), None, "a different size is not the same file");
    assert_eq!(found("6").as_deref(), Some(r"C:\Mirror\F\Old\d.mp3"));
    assert!(row(&audit, "6").size_unchecked);
    assert!(!row(&audit, "4").size_unchecked);
    assert_eq!(found("7").as_deref(), Some(r"C:\NAS copy\House\e.mp3"));
    assert_eq!(found("10").as_deref(), Some(r"C:\Music\g.mp3"));
    assert_eq!(
        found("13").as_deref(),
        Some(r"C:\Users\Me\Dropbox\Album folder\Track.flac")
    );

    assert_eq!(row(&audit, "10").cloud, Some(CloudForm::Uploaded));
    assert_eq!(row(&audit, "13").cloud, Some(CloudForm::ProviderRelative));
    assert_eq!(row(&audit, "14").cloud, Some(CloudForm::ProviderRelative));
    assert_eq!(row(&audit, "1").cloud, None);

    assert_eq!(row(&audit, "11").twin.as_deref(), Some("1"));
    assert_eq!(row(&audit, "1").twin.as_deref(), Some("11"));
    assert_eq!(row(&audit, "18").twin.as_deref(), Some("17"));
    assert_eq!(
        audit.twins,
        TwinStats {
            pairs: 2,
            cloud_older: 1,
            local_older: 1
        }
    );
    assert!(row(&audit, "1").flags().contains(&text::FLAG_TWIN));
    assert!(!row(&audit, "11").flags().contains(&text::FLAG_TWIN));

    assert_eq!(audit.shared_paths, 3);
    let shared: BTreeSet<_> = audit
        .rows
        .iter()
        .filter(|r| r.shared_path)
        .map(|r| r.entry.id.as_str())
        .collect();
    assert_eq!(shared, BTreeSet::from(["1", "11", "17", "18", "20", "21"]));

    assert!(row(&audit, "17").sampler_slot && row(&audit, "18").sampler_slot);
    assert!(row(&audit, "19").sampler_capture && !row(&audit, "19").sampler_slot);
    assert!(row(&audit, "16").online_only);

    let roots: HashMap<_, _> = audit
        .unresolved_roots
        .iter()
        .map(|r| (r.root.as_str(), (r.entries, r.state)))
        .collect();
    assert_eq!(audit.unresolved_roots[0].root, "C:");
    assert_eq!(roots["C:"], (4, RootState::Available));
    assert_eq!(roots[r"C:\Users\Other"], (1, RootState::Available));
    assert_eq!(roots["D:"], (1, RootState::NotConnected));
    assert_eq!(roots[r"\\NAS\Other"], (1, RootState::Unknown));
    assert_eq!(roots["/Users/dj"], (1, RootState::Unknown));
    assert_eq!(roots.len(), 5);
}

#[test]
fn ownership_decides_missing_only_where_this_library_records_it() {
    let (_, probe, sampler, _) = windows_library();
    let mut theirs = entry("1", r"C:\Music\gone.mp3");
    theirs.database = "200".into();
    let entries = vec![theirs, entry("2", r"C:\Music\gone2.mp3")];
    let cx = Context {
        dbid: Some("100"),
        device: Some("1"),
        sampler_slots: &sampler,
        remaps: &[],
    };
    let audit = classify(entries.clone(), &cx, &probe);
    assert_eq!(row(&audit, "1").class, Class::OtherComputer);
    assert_eq!(row(&audit, "2").class, Class::Missing);
    // Without a recorded identity, nothing can be called another computer's.
    let unknown = Context {
        dbid: None,
        device: None,
        ..cx
    };
    let audit = classify(entries, &unknown, &probe);
    assert_eq!(audit.count(Class::Missing), 2);
}

#[test]
fn the_import_mapping_relocates_and_finds_cloud_copies() {
    let mut probe = Fake::new(Host::Unix);
    probe
        .mapped
        .insert("/Old/Music/a.wav".into(), PathBuf::from("/Mapped/a.wav"));
    probe
        .mapped
        .insert("/Sets/b.wav".into(), PathBuf::from("/Mapped/b.wav"));
    let entries = vec![
        entry("1", "/Old/Music/a.wav"),
        cloud("2", "/Sets/b.wav", r"C:\Users\Other\Dropbox\Sets\b.wav"),
    ];
    let sampler = HashSet::new();
    let cx = Context {
        dbid: None,
        device: None,
        sampler_slots: &sampler,
        remaps: &[],
    };
    let audit = classify(entries, &cx, &probe);
    assert_eq!(row(&audit, "1").class, Class::Relocatable);
    assert_eq!(row(&audit, "1").found.as_deref(), Some("/Mapped/a.wav"));
    assert_eq!(row(&audit, "2").class, Class::CloudLocalCopy);
    assert_eq!(row(&audit, "2").found.as_deref(), Some("/Mapped/b.wav"));
}

#[test]
fn a_mac_finds_moved_volumes_and_windows_drives_and_keeps_posix_case() {
    let recorded = RecordedPath::parse("/Volumes/OldDisk/Music/x.mp3").unwrap();
    let posix = recorded.host_path(Host::Unix).unwrap();
    assert_eq!(posix.to_str(), Some("/Volumes/OldDisk/Music/x.mp3"));
    let mut probe = Fake::new(Host::Unix)
        .file("/Volumes/USB/Music/x.mp3", Some(9))
        .file("/Volumes/USB/Music/y.mp3", Some(4))
        .file("/Users/dj/Music/Café.mp3", Some(1))
        .root("/Volumes/OldDisk", false)
        .root("/Volumes/USB", true)
        .root("/Users/dj", true);
    probe.volumes = vec![PathBuf::from("/Volumes/USB")];
    let entries = vec![
        sized(entry("1", "/Volumes/OldDisk/Music/x.mp3"), 9),
        entry("2", r"D:\Music\y.mp3"),
        entry("3", "/Users/dj/Music/Café.mp3"),
        entry("4", r"E:\Music\z.mp3"),
        cloud(
            "5",
            "/contents_100/a/b/cafe.mp3",
            "/Users/dj/Music/Cafe\u{301}.mp3",
        ),
        cloud(
            "6",
            "/contents_100/a/b/cafe(2).mp3",
            "/users/dj/music/café.mp3",
        ),
        entry("7", "/Users/dj/Music/gone.mp3"),
        sized(entry("8", "/Volumes/OldDisk/Music/y.mp3"), 5),
    ];
    let sampler = HashSet::new();
    let cx = Context {
        dbid: Some("100"),
        device: Some("1"),
        sampler_slots: &sampler,
        remaps: &[],
    };
    let audit = classify(entries, &cx, &probe);
    assert_eq!(row(&audit, "1").class, Class::Relocatable);
    assert_eq!(
        row(&audit, "1").found.as_deref(),
        Some("/Volumes/USB/Music/x.mp3")
    );
    assert_eq!(row(&audit, "2").class, Class::Relocatable);
    assert_eq!(
        row(&audit, "2").found.as_deref(),
        Some("/Volumes/USB/Music/y.mp3")
    );
    assert!(row(&audit, "2").size_unchecked);
    assert_eq!(row(&audit, "3").class, Class::Present);
    assert_eq!(row(&audit, "4").class, Class::Unverified);
    assert_eq!(row(&audit, "5").class, Class::CloudTwin);
    assert_eq!(row(&audit, "6").class, Class::CloudOnly);
    assert_eq!(row(&audit, "7").class, Class::Missing);
    assert_eq!(row(&audit, "8").class, Class::Missing, "size differs");
    let roots: HashMap<_, _> = audit
        .unresolved_roots
        .iter()
        .map(|r| (r.root.as_str(), (r.entries, r.state)))
        .collect();
    assert_eq!(roots["E:"], (1, RootState::Unknown));
    assert_eq!(roots["/Users/dj"], (1, RootState::Available));
    assert_eq!(roots["/Volumes/OldDisk"], (1, RootState::NotConnected));
}

#[test]
fn the_filter_selects_classes_and_searches_names_paths_and_flags() {
    let (entries, probe, sampler, remaps) = windows_library();
    let cx = Context {
        dbid: Some("100"),
        device: Some("1"),
        sampler_slots: &sampler,
        remaps: &remaps,
    };
    let audit = classify(entries, &cx, &probe);
    let shown = |filter: &Filter| {
        audit
            .rows
            .iter()
            .filter(|r| filter.matches(r, &r.search_text()))
            .map(|r| r.entry.id.clone())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(shown(&Filter::default()).len(), 21);
    let missing = Filter {
        classes: BTreeSet::from([Class::Missing]),
        text: String::new(),
    };
    assert_eq!(
        shown(&missing),
        BTreeSet::from(["2", "5", "19", "20", "21"].map(String::from))
    );
    let text = |t: &str| Filter {
        classes: BTreeSet::new(),
        text: t.into(),
    };
    assert_eq!(
        shown(&text("  DUP.MP3 ")),
        BTreeSet::from(["20", "21"].map(String::from))
    );
    assert_eq!(
        shown(&text("sampler slot")),
        BTreeSet::from(["17", "18"].map(String::from))
    );
    assert_eq!(
        shown(&text(r"e:\sets")),
        BTreeSet::from(["4"].map(String::from))
    );
    let both = Filter {
        classes: BTreeSet::from([Class::Missing, Class::Present]),
        text: "sampler".into(),
    };
    assert_eq!(shown(&both), BTreeSet::from(["17", "19"].map(String::from)));
}

#[test]
fn sampler_copy_cautions_preserve_slot_and_twin_identity() -> Result<()> {
    let sampler = HashSet::from(["1".to_string()]);
    let entries = vec![
        sized(entry("1", r"C:\Pads\Kick.wav"), 4096),
        sized(
            cloud("2", "/contents_x/upload.wav", "c:/pads/kick.wav"),
            4096,
        ),
        sized(
            cloud("3", "/contents_x/unknownartist/unknownalbum/KICK.WAV", ""),
            4096,
        ),
        sized(cloud("4", "/contents_x/kick.wav", ""), 4100),
        cloud("5", "/contents_x/kick.wav", ""),
        sized(entry("6", "D:/other/kick.wav"), 4096),
    ];
    let audit = classify(entries, &own(&sampler), &Fake::new(Host::Windows));
    assert!(row(&audit, "1").sampler_slot);
    assert_eq!(
        row(&audit, "2").sampler_match,
        Some(SamplerMatch::SharedPath)
    );
    let copy = row(&audit, "3");
    assert_eq!(copy.sampler_match, Some(SamplerMatch::NameAndSize));
    assert!(copy.flags().contains(&text::FLAG_SAMPLER_FILE));
    assert!(!copy.sampler_slot && copy.twin.is_none() && !copy.shared_path);
    for id in ["1", "4", "5", "6"] {
        assert!(row(&audit, id).sampler_match.is_none(), "{id}");
    }
    let csv = to_csv(&audit.rows);
    assert!(csv.contains(",shared_path\r\n") && csv.contains(",name_and_size\r\n"));
    let json: serde_json::Value = serde_json::from_str(&to_json(&audit, [copy])?)?;
    assert_eq!(json["rows"][0]["sampler_match"], "name_and_size");
    Ok(())
}

#[test]
fn csv_and_json_exports_hold_every_row_and_quote_names() -> Result<()> {
    let (mut entries, probe, sampler, remaps) = windows_library();
    entries[0].title = "Hello, \"World\"\nPart 2".into();
    let cx = Context {
        dbid: Some("100"),
        device: Some("1"),
        sampler_slots: &sampler,
        remaps: &remaps,
    };
    let audit = classify(entries, &cx, &probe);
    let csv = to_csv(&audit.rows);
    assert!(csv.starts_with('\u{feff}'));
    let mut lines = csv.trim_start_matches('\u{feff}').split("\r\n");
    assert_eq!(lines.next(), Some(CSV_HEADER.join(",").as_str()));
    assert!(csv.contains(
        "1,present,\"Hello, \"\"World\"\"\nPart 2\",Artist,C:/Music/a.mp3,,,,,11,yes,no,no,no,100,1,100,C:,no,\r\n"
    ));
    assert!(csv.contains(
        "4,relocatable,Title 4,Artist,D:\\Sets\\b.mp3,,E:\\Sets\\b.mp3,,,,no,no,no,no,200,1,100,D:,no,\r\n"
    ));
    assert_eq!(csv.matches("\r\n").count(), 22);

    let json: serde_json::Value = serde_json::from_str(&to_json(&audit, &audit.rows)?)?;
    assert_eq!(json["schema"], 1);
    assert_eq!(json["report"], "Recordbox location audit");
    assert_eq!(json["counts"]["present"], 3);
    assert_eq!(json["counts"]["cloud_twin"], 2);
    assert_eq!(json["twins"]["pairs"], 2);
    assert_eq!(json["shared_paths"], 3);
    assert_eq!(json["entries"], 21);
    let rows = json["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 21);
    let eleven = rows.iter().find(|r| r["id"] == "11").unwrap();
    assert_eq!(eleven["class"], "cloud_twin");
    assert_eq!(eleven["cloud"], "uploaded");
    assert_eq!(eleven["twin"], "1");
    assert_eq!(eleven["original"], r"c:\MUSIC\a.mp3");
    // A filtered export names how many entries it holds.
    let some: Vec<_> = audit
        .rows
        .iter()
        .filter(|r| r.class == Class::Missing)
        .collect();
    let json: serde_json::Value = serde_json::from_str(&to_json(&audit, some)?)?;
    assert_eq!(json["entries"], 5);
    assert_eq!(
        json["counts"]["present"], 3,
        "counts describe the whole audit"
    );
    Ok(())
}

#[test]
fn reports_never_replace_the_library_or_its_sidecars() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    let library = dir.join("rekordbox");
    let share = dir.join("share");
    let out = dir.join("out");
    for d in [&library, &share, &out] {
        std::fs::create_dir(d)?;
    }
    let protected = [library.as_path(), share.as_path()];
    for refused in [
        library.join("report.csv"),
        share.join("nested").join("report.json"),
        out.join("master.db"),
        out.join("MASTER.DB-WAL"),
        out.join("library.db-shm"),
        out.join("library.db-journal"),
        out.join("copy.db"),
        out.join("missing").join("report.csv"),
    ] {
        assert!(
            write_report(&refused, b"x", &protected).is_err(),
            "{}",
            refused.display()
        );
        assert!(!refused.exists());
    }
    let report = out.join("locations.csv");
    write_report(&report, b"first", &protected)?;
    write_report(&report, b"second", &protected)?;
    assert_eq!(std::fs::read(&report)?, b"second");
    assert_eq!(
        std::fs::read_dir(&out)?.count(),
        1,
        "no temporary file left"
    );
    Ok(())
}

#[test]
fn the_host_probe_reads_metadata_and_refuses_links_and_relative_paths() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    let song = dir.join("song.wav");
    std::fs::write(&song, b"fixture")?;
    let probe = HostProbe::new(None);
    assert_eq!(
        probe.file(&song),
        Lookup::File {
            len: Some(7),
            online_only: false
        }
    );
    assert_eq!(probe.file(&dir.join("absent.wav")), Lookup::Absent);
    assert_eq!(probe.file(&dir), Lookup::Absent, "a folder is not a file");
    assert_eq!(probe.file(Path::new("song.wav")), Lookup::Unchecked);
    assert_eq!(probe.root(&dir), Some(true));
    assert_eq!(probe.root(&dir.join("absent")), Some(false));
    assert_eq!(probe.root(&song), Some(false), "a file is not a folder");
    assert_eq!(probe.root(Path::new("relative")), None);
    #[cfg(unix)]
    {
        let link = dir.join("link.wav");
        std::os::unix::fs::symlink(&song, &link)?;
        assert_eq!(probe.file(&link), Lookup::Unchecked);
    }
    Ok(())
}

#[test]
fn entries_are_read_from_optional_columns_and_tombstones_are_left_out() -> Result<()> {
    let c = Connection::open_in_memory()?;
    c.execute_batch(
        "CREATE TABLE djmdContent(ID, FolderPath, rb_local_deleted);
         INSERT INTO djmdContent VALUES (1, '/a.wav', NULL), (2, '/b.wav', 0), (3, '/c.wav', 1);",
    )?;
    let entries = read_entries(&c)?;
    assert_eq!(
        entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        ["1", "2"]
    );
    assert_eq!(entries[0].original, "");
    assert_eq!(entries[0].size, 0);
    assert!(read_sampler_slots(&c).is_empty());

    let c = Connection::open_in_memory()?;
    c.execute_batch(
        "CREATE TABLE djmdArtist(ID, Name);
         INSERT INTO djmdArtist VALUES (5, 'Someone');
         CREATE TABLE djmdContent(ID, FolderPath, OrgFolderPath, FileSize, ServiceID, CloudID,
            DeviceID, MasterDBID, FileType, Title, ArtistID, created_at, rb_local_deleted);
         INSERT INTO djmdContent VALUES (7, '/contents_1/a/b/c.wav', 'C:/Music/c.wav', 1234, 2, NULL,
            9, 100, 11, 'Song', 5, '2024-01-01 00:00:00.000 +00:00', 0);
         CREATE TABLE djmdSongSampler(ContentID, rb_local_deleted);
         INSERT INTO djmdSongSampler VALUES (7, 0), (8, 1), (9, NULL);",
    )?;
    let e = &read_entries(&c)?[0];
    assert_eq!(
        (
            e.title.as_str(),
            e.artist.as_str(),
            e.original.as_str(),
            e.size
        ),
        ("Song", "Someone", "C:/Music/c.wav", 1234)
    );
    assert_eq!(
        (e.service.as_str(), e.device.as_str(), e.database.as_str()),
        ("2", "9", "100")
    );
    assert_eq!(e.created, "2024-01-01 00:00:00.000 +00:00");
    assert_eq!(
        read_sampler_slots(&c),
        HashSet::from(["7".to_string(), "9".to_string()])
    );
    Ok(())
}

fn own(sampler: &HashSet<String>) -> Context<'_> {
    Context {
        dbid: Some("100"),
        device: Some("1"),
        sampler_slots: sampler,
        remaps: &[],
    }
}

#[test]
fn refused_paths_on_unused_or_empty_letters_are_absent_and_their_roots_not_connected() {
    // The rules the real probe applies after `plain_entry` refuses a path.
    assert_eq!(
        after_refusal(Some(DriveState::Unused), None),
        Lookup::Absent
    );
    assert_eq!(
        after_refusal(Some(DriveState::NoMedia), None),
        Lookup::Absent
    );
    assert_eq!(
        after_refusal(Some(DriveState::Other), None),
        Lookup::Unchecked
    );
    assert_eq!(
        after_refusal(Some(DriveState::Local), None),
        Lookup::Unchecked
    );
    assert_eq!(after_refusal(None, None), Lookup::Unchecked);
    assert_eq!(
        after_refusal(None, Some(9)),
        Lookup::File {
            len: Some(9),
            online_only: true
        }
    );
    assert_eq!(drive_root(Some(DriveState::Local)), Some(true));
    assert_eq!(drive_root(Some(DriveState::NoMedia)), Some(false));
    assert_eq!(drive_root(Some(DriveState::Unused)), Some(false));
    assert_eq!(drive_root(Some(DriveState::Other)), None);
    assert_eq!(drive_root(None), None);

    // #200: a disk that was D: is gone; G: is an empty card-reader slot;
    // Z: is a network drive, which is never checked.
    let probe = Fake::new(Host::Windows)
        .drive('C', DriveState::Local)
        .drive('G', DriveState::NoMedia)
        .drive('Z', DriveState::Other);
    let sampler = HashSet::new();
    let audit = classify(
        vec![
            entry("1", r"D:\Sets\gone.mp3"),
            entry("2", r"G:\Card\take.wav"),
            entry("3", r"Z:\Share\song.mp3"),
            entry("4", "d:/Sets/other.mp3"),
        ],
        &own(&sampler),
        &probe,
    );
    assert_eq!(row(&audit, "1").class, Class::Missing);
    assert_eq!(row(&audit, "2").class, Class::Missing);
    assert_eq!(row(&audit, "3").class, Class::Unverified);
    let roots: HashMap<_, _> = audit
        .unresolved_roots
        .iter()
        .map(|r| (r.root.as_str(), (r.entries, r.state)))
        .collect();
    assert_eq!(roots["D:"], (2, RootState::NotConnected));
    assert_eq!(roots["G:"], (1, RootState::NotConnected));
    assert_eq!(roots["Z:"], (1, RootState::Unknown));
}

#[test]
fn another_computers_entry_is_never_relocatable_only_flagged() {
    let probe = Fake::new(Host::Windows)
        .drive('C', DriveState::Local)
        .drive('E', DriveState::Local)
        .file(r"E:\Sets\b.mp3", Some(200))
        .file(r"C:\Mirror\Old\c.mp3", Some(0));
    let mut probe = probe;
    probe.volumes = vec![PathBuf::from(r"C:\"), PathBuf::from(r"E:\")];
    let mut theirs = sized(entry("1", r"D:\Sets\b.mp3"), 200);
    theirs.device = "2".into();
    let mut database = entry("2", r"F:\Old\c.mp3");
    database.database = "200".into();
    let mine = sized(entry("3", r"D:\Sets\b.mp3"), 200);
    let sampler = HashSet::new();
    let remaps = [Remap::parse("F:", PathBuf::from(r"C:\Mirror")).unwrap()];
    let cx = Context {
        remaps: &remaps,
        ..own(&sampler)
    };
    let audit = classify(vec![theirs, database, mine], &cx, &probe);
    for id in ["1", "2"] {
        let r = row(&audit, id);
        assert_eq!(r.class, Class::OtherComputer, "entry {id}");
        assert!(r.found.is_some(), "entry {id}");
        assert!(r.flags().contains(&text::FLAG_COPY_HERE), "entry {id}");
    }
    assert_eq!(row(&audit, "3").class, Class::Relocatable);
    assert!(!row(&audit, "3").flags().contains(&text::FLAG_COPY_HERE));
    assert_eq!(audit.count(Class::Relocatable), 1);
}

#[test]
fn a_file_found_elsewhere_that_is_already_another_entry_is_flagged() {
    let mut probe = Fake::new(Host::Windows)
        .drive('E', DriveState::Local)
        .file(r"E:\Sets\b.mp3", Some(200));
    probe.volumes = vec![PathBuf::from(r"E:\")];
    let sampler = HashSet::new();
    let audit = classify(
        vec![
            sized(entry("1", r"D:\Sets\b.mp3"), 200),
            sized(entry("2", "e:/sets/B.mp3"), 200),
        ],
        &own(&sampler),
        &probe,
    );
    let moved = row(&audit, "1");
    assert_eq!(moved.class, Class::Relocatable);
    assert_eq!(moved.found_entry.as_deref(), Some("2"));
    assert!(moved.flags().contains(&text::FLAG_FOUND_TAKEN));
    let present = row(&audit, "2");
    assert_eq!(present.class, Class::Present);
    assert_eq!(present.found_entry, None);
    assert!(to_csv(&audit.rows).contains(r"D:\Sets\b.mp3,,E:\Sets\b.mp3,2,"));
}

#[test]
fn posix_roots_are_checked_like_drives() {
    let probe = Fake::new(Host::Unix)
        .root("/media/dj/USB", false)
        .root("/Users/dj", false)
        .root("/srv", true);
    let sampler = HashSet::new();
    let audit = classify(
        vec![
            entry("1", "/media/dj/USB/Music/a.mp3"),
            entry("2", "/Users/dj/Music/b.mp3"),
            entry("3", "//Users/dj/Music/c.mp3"),
            entry("4", "/srv/music/d.mp3"),
            entry("5", "/home/dj/e.mp3"),
        ],
        &own(&sampler),
        &probe,
    );
    let roots: HashMap<_, _> = audit
        .unresolved_roots
        .iter()
        .map(|r| (r.root.as_str(), (r.entries, r.state)))
        .collect();
    assert_eq!(roots["/media/dj/USB"], (1, RootState::NotConnected));
    assert_eq!(roots["/Users/dj"], (2, RootState::Missing));
    assert_eq!(roots["/srv"], (1, RootState::Available));
    assert_eq!(roots["/home/dj"], (1, RootState::Unknown));
    assert_eq!(row(&audit, "3").class, Class::Missing);
}

#[test]
fn each_recorded_root_is_looked_at_once() {
    let probe = Fake::new(Host::Windows).drive('C', DriveState::Local);
    let sampler = HashSet::new();
    let entries = (0..8)
        .map(|i| {
            let drive = if i < 5 { 'D' } else { 'E' };
            entry(&i.to_string(), &format!(r"{drive}:\Sets\{i}.mp3"))
        })
        .collect();
    let audit = classify(entries, &own(&sampler), &probe);
    assert_eq!(audit.count(Class::Missing), 8);
    assert_eq!(probe.root_calls.get(), 2);
}

#[test]
fn a_cancelled_audit_stops_and_progress_counts_entries() {
    let probe = Fake::new(Host::Unix);
    let sampler = HashSet::new();
    let entries: Vec<_> = (0..600)
        .map(|i| entry(&i.to_string(), &format!("/Music/{i}.mp3")))
        .collect();
    let progress = Progress::default();
    let audit = classify_with(entries.clone(), &own(&sampler), &probe, &progress);
    assert_eq!(audit.map(|a| a.rows.len()), Some(600));
    assert_eq!(progress.get(), (Stage::Locating, 600, 600));
    let cancelled = Progress::default();
    cancelled.cancel();
    assert!(classify_with(entries, &own(&sampler), &probe, &cancelled).is_none());
}

#[test]
fn the_host_probe_checks_each_folder_once_and_keeps_its_verdict() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    std::fs::create_dir(dir.join("music"))?;
    std::fs::write(dir.join("music").join("a.wav"), b"aa")?;
    let probe = HostProbe::new(None);
    assert_eq!(
        probe.file(&dir.join("music").join("a.wav")),
        Lookup::File {
            len: Some(2),
            online_only: false
        }
    );
    assert_eq!(probe.file(&dir.join("music").join("b.wav")), Lookup::Absent);
    assert_eq!(probe.file(&dir.join("gone").join("a.wav")), Lookup::Absent);
    assert_eq!(probe.folders.borrow().len(), 2, "one verdict per folder");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("music"), dir.join("linked"))?;
        assert_eq!(
            probe.file(&dir.join("linked").join("a.wav")),
            Lookup::Unchecked
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn a_mount_point_counts_as_connected_only_with_a_file_system_on_it() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    assert_eq!(mounted(Path::new("/proc")), Some(true));
    assert_eq!(mounted(&dir), Some(false), "an empty folder is not a mount");
    assert_eq!(mounted(&dir.join("absent")), Some(false));
    assert!(mount_point(Path::new("/media/dj/USB")));
    assert!(mount_point(Path::new("/run/media/dj/USB")));
    assert!(mount_point(Path::new("/mnt/disk")));
    assert!(!mount_point(Path::new("/media/dj")));
    assert!(!mount_point(Path::new("/Users/dj")));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_report_name_that_resolves_to_a_database_or_the_library_is_refused() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    let library = dir.join("rekordbox");
    let out = dir.join("out");
    std::fs::create_dir(&library)?;
    std::fs::create_dir(&out)?;
    let wal = dir.join("elsewhere").join("master.db-wal");
    std::fs::create_dir(wal.parent().unwrap())?;
    std::fs::write(&wal, b"wal")?;
    std::fs::write(library.join("notes.txt"), b"keep")?;
    // A link stands in for a Windows short name such as MASTER~1.DB-.
    std::os::unix::fs::symlink(&wal, out.join("report.csv"))?;
    std::os::unix::fs::symlink(library.join("notes.txt"), out.join("notes.csv"))?;
    let protected = [library.as_path()];
    for name in ["report.csv", "notes.csv"] {
        let error = write_report(&out.join(name), b"x", &protected).unwrap_err();
        assert!(error.to_string().contains(text::REPORT_TARGET), "{error}");
    }
    assert_eq!(std::fs::read(&wal)?, b"wal");
    assert_eq!(std::fs::read(library.join("notes.txt"))?, b"keep");
    Ok(())
}
