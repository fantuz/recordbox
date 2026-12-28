//! Read-only OneTagger integration. Catalog requests carry an artist and full title.
//! Local file inspection has a separate capability, command and user controls.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(crate) mod file_inspection;

pub const PROVIDER: &str = "MusicBrainz";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Provider {
    MusicBrainz,
    Itunes,
    Deezer,
    ItunesGb,
    Discogs,
    Beatport,
    Jamendo,
    Spotify,
}

impl Provider {
    pub(crate) const ALL: [Self; 8] = [
        Self::MusicBrainz,
        Self::Itunes,
        Self::Deezer,
        Self::ItunesGb,
        Self::Discogs,
        Self::Beatport,
        Self::Jamendo,
        Self::Spotify,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::MusicBrainz => PROVIDER,
            Self::Itunes => "iTunes",
            Self::Deezer => "Deezer",
            Self::ItunesGb => "iTunes GB",
            Self::Discogs => "Discogs",
            Self::Beatport => "Beatport",
            Self::Jamendo => "Jamendo",
            Self::Spotify => "Spotify US",
        }
    }

    pub(crate) fn cli_id(self) -> &'static str {
        match self {
            Self::MusicBrainz => "musicbrainz",
            Self::Itunes => "itunes",
            Self::Deezer => "deezer",
            Self::ItunesGb => "itunes-gb",
            Self::Discogs => "discogs",
            Self::Beatport => "beatport",
            Self::Jamendo => "jamendo",
            Self::Spotify => "spotify",
        }
    }

    pub(crate) fn setup_hint(self) -> Option<&'static str> {
        match self {
            Self::Discogs => Some("Set ONETAGGER_DISCOGS_TOKEN before starting recordbox."),
            Self::Beatport => Some("Set ONETAGGER_BEATPORT_TOKEN to an authorized Beatport access token before starting recordbox."),
            Self::Jamendo => Some("Set ONETAGGER_JAMENDO_CLIENT_ID to your Jamendo application ID before starting recordbox."),
            Self::Spotify => Some("Set ONETAGGER_SPOTIFY_CLIENT_ID and ONETAGGER_SPOTIFY_CLIENT_SECRET for an authorized Spotify application before starting recordbox."),
            _ => None,
        }
    }

    pub(crate) fn request_budget(self) -> Self {
        match self {
            Self::ItunesGb => Self::Itunes,
            other => other,
        }
    }

    pub(crate) fn gap(self) -> Duration {
        Duration::from_secs(match self {
            Self::Itunes | Self::ItunesGb => 3,
            Self::Deezer
            | Self::MusicBrainz
            | Self::Discogs
            | Self::Beatport
            | Self::Jamendo
            | Self::Spotify => 1,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProviderError {
    RateLimited,
    AccountQuota,
    AccessDenied,
    Unsupported,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::RateLimited => "Provider asked OneTagger to pause",
            Self::AccountQuota => "The configured application reached its provider quota",
            Self::AccessDenied => "The service denied access to the configured application",
            Self::Unsupported => "This executable does not support the requested lookup",
        })
    }
}

impl std::error::Error for ProviderError {}

pub(crate) const MAX_TEXT_BYTES: usize = 512;
const MAX_REPLY_BYTES: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(75);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchTags {
    pub genres: Vec<String>,
    pub styles: Vec<String>,
    pub label: String,
    pub provider: String,
    pub matched_artist: String,
    pub matched_title: String,
    pub recording_id: String,
    pub track_id: String,
    pub release_id: String,
    pub genre_scope: String,
    pub track_position: String,
    pub track_slug: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LookupOutcome {
    Matched(Box<MatchTags>),
    NoMatch,
    Ambiguous,
}

impl MatchTags {
    /// A release-level ID is meaningful only with its own catalog's track identification.
    pub(crate) fn release_track(&self) -> Option<&str> {
        if self.provider == "Spotify US" {
            return (spotify_id(&self.track_id)
                && spotify_id(&self.release_id)
                && self.recording_id.is_empty()
                && self.track_position.is_empty())
            .then_some(self.track_id.as_str());
        }
        if !catalog_id(&self.release_id) || !self.recording_id.is_empty() {
            return None;
        }
        match self.provider.as_str() {
            "Discogs" if self.track_id.is_empty() && valid_position(&self.track_position) => {
                Some(self.track_position.trim())
            }
            "iTunes" | "iTunes GB" | "Deezer" | "Beatport" | "Jamendo"
                if catalog_id(&self.track_id) && self.track_position.is_empty() =>
            {
                Some(&self.track_id)
            }
            _ => None,
        }
    }

    pub(crate) fn has_verified_identity(&self) -> bool {
        if !valid_text(&self.matched_artist) || !valid_text(&self.matched_title) {
            return false;
        }
        if self.provider == PROVIDER {
            return recording_id(&self.recording_id)
                && self.track_id.is_empty()
                && self.release_id.is_empty()
                && self.track_position.is_empty();
        }
        if self.provider == "Jamendo" && self.release_id.is_empty() {
            return catalog_id(&self.track_id)
                && self.recording_id.is_empty()
                && self.track_position.is_empty();
        }
        self.release_track().is_some()
    }

    pub(crate) fn source_url(&self) -> Option<String> {
        match self.provider.as_str() {
            PROVIDER if recording_id(&self.recording_id) => Some(format!(
                "https://musicbrainz.org/recording/{}",
                self.recording_id
            )),
            "iTunes" | "iTunes GB"
                if catalog_id(&self.track_id) && catalog_id(&self.release_id) =>
            {
                Some(format!(
                    "https://music.apple.com/{}/album/{}?i={}",
                    if self.provider == "iTunes GB" {
                        "gb"
                    } else {
                        "us"
                    },
                    self.release_id,
                    self.track_id
                ))
            }
            "Discogs" if catalog_id(&self.release_id) && valid_position(&self.track_position) => {
                Some(format!(
                    "https://www.discogs.com/release/{}",
                    self.release_id
                ))
            }
            "Beatport" if catalog_id(&self.track_id) && valid_slug(&self.track_slug) => {
                Some(format!(
                    "https://www.beatport.com/track/{}/{}",
                    self.track_slug, self.track_id
                ))
            }
            "Jamendo" if catalog_id(&self.track_id) => {
                Some(format!("https://www.jamendo.com/track/{}", self.track_id))
            }
            "Spotify US" if spotify_id(&self.track_id) => {
                Some(format!("https://open.spotify.com/track/{}", self.track_id))
            }
            "Deezer" if catalog_id(&self.track_id) => {
                Some(format!("https://www.deezer.com/track/{}", self.track_id))
            }
            _ => None,
        }
    }
}

#[derive(Serialize)]
struct Request<'a> {
    artist: &'a str,
    title: &'a str,
}

#[derive(Deserialize)]
struct Reply {
    schema: u32,
    provider: String,
    status: String,
    candidates: Vec<Candidate>,
}

#[derive(Deserialize)]
struct Candidate {
    #[serde(default)]
    recording_id: String,
    #[serde(default)]
    track_id: String,
    #[serde(default)]
    release_id: String,
    #[serde(default)]
    genre_scope: String,
    #[serde(default)]
    track_position: String,
    #[serde(default)]
    track_slug: String,
    artist: String,
    title: String,
    #[serde(default)]
    genres: Vec<String>,
    #[serde(default)]
    styles: Vec<String>,
    #[serde(default)]
    label: String,
}

fn valid_text(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= MAX_TEXT_BYTES && !s.chars().any(char::is_control)
}

pub(crate) fn valid_query(artist: &str, title: &str) -> bool {
    valid_text(artist.trim()) && valid_text(title.trim())
}

fn identity(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn valid_position(s: &str) -> bool {
    s.len() <= 32 && valid_text(s)
}

fn recording_id(s: &str) -> bool {
    s.len() == 36
        && s != "00000000-0000-0000-0000-000000000000"
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn spotify_id(s: &str) -> bool {
    s.len() == 22 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn valid_slug(s: &str) -> bool {
    !s.is_empty() && s.len() <= 200 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn catalog_id(s: &str) -> bool {
    !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u64>().is_ok()
}

fn verified_tags(values: Vec<String>) -> Result<Vec<String>> {
    ensure!(values.len() <= 64, "OneTagger returned too many tag values");
    let mut result = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for value in values {
        ensure!(
            valid_text(&value),
            "OneTagger returned an invalid tag value"
        );
        let value = value.trim();
        if seen.insert(identity(value)) {
            result.push(value.to_owned());
        }
    }
    Ok(result)
}

fn decode(bytes: &[u8], request: &Request<'_>, provider: Provider) -> Result<LookupOutcome> {
    ensure!(
        bytes.len() <= MAX_REPLY_BYTES,
        "OneTagger lookup reply exceeds 64 KiB"
    );
    let reply: Reply = serde_json::from_slice(bytes).context("Invalid OneTagger lookup reply")?;
    let schema = if provider == Provider::MusicBrainz {
        1
    } else {
        2
    };
    ensure!(
        reply.schema == schema && reply.provider == provider.name(),
        "Unsupported OneTagger lookup reply"
    );
    match reply.status.as_str() {
        "no_match" | "ambiguous" => {
            ensure!(
                schema == 1 || reply.candidates.is_empty(),
                "Unconfirmed catalog result contained candidates"
            );
            return Ok(if reply.status == "ambiguous" {
                LookupOutcome::Ambiguous
            } else {
                LookupOutcome::NoMatch
            });
        }
        "matched" => {}
        _ => bail!("Unknown OneTagger lookup status"),
    }
    ensure!(
        reply.candidates.len() == 1,
        "OneTagger marked a non-unique result as matched"
    );
    let hit = reply.candidates.into_iter().next().unwrap();
    ensure!(
        valid_text(&hit.artist)
            && valid_text(&hit.title)
            && identity(&hit.artist) == identity(request.artist)
            && identity(&hit.title) == identity(request.title),
        "OneTagger returned a different recording or edition"
    );
    ensure!(
        provider == Provider::Beatport || hit.track_slug.is_empty(),
        "Unexpected catalog path segment"
    );
    let scope = match provider {
        Provider::MusicBrainz => "recording",
        Provider::Discogs => {
            ensure!(hit.genre_scope == "release", "Invalid Discogs tag scope");
            "release"
        }
        Provider::Beatport => {
            ensure!(hit.genre_scope == "track", "Invalid Beatport genre scope");
            "track"
        }
        Provider::Jamendo => {
            ensure!(
                hit.genre_scope == "track" && hit.styles.is_empty() && hit.label.is_empty(),
                "Unexpected Jamendo metadata scope"
            );
            "track"
        }
        Provider::Spotify => {
            ensure!(
                hit.genre_scope == "none"
                    && hit.genres.is_empty()
                    && hit.styles.is_empty()
                    && hit.label.is_empty(),
                "Spotify lookup reports recording identity only"
            );
            "none"
        }
        Provider::Itunes | Provider::ItunesGb | Provider::Deezer => {
            let scope = if provider != Provider::Deezer {
                "track"
            } else {
                "release"
            };
            ensure!(
                hit.genre_scope == scope
                    && hit.styles.is_empty()
                    && (provider == Provider::Deezer || hit.label.is_empty()),
                "Unexpected field or tag scope for {}",
                provider.name()
            );
            scope
        }
    };
    let genres = verified_tags(hit.genres)?;
    let styles = verified_tags(hit.styles)?;
    let label = hit.label.trim();
    ensure!(
        hit.label.is_empty() || valid_text(&hit.label),
        "OneTagger returned an invalid label"
    );
    let tags = MatchTags {
        genres,
        styles,
        label: label.to_owned(),
        provider: reply.provider,
        matched_artist: hit.artist.trim().to_owned(),
        matched_title: hit.title.trim().to_owned(),
        recording_id: hit.recording_id,
        track_id: hit.track_id,
        release_id: hit.release_id,
        genre_scope: scope.into(),
        track_position: hit.track_position,
        track_slug: if valid_slug(&hit.track_slug) {
            hit.track_slug
        } else {
            String::new()
        },
    };
    ensure!(
        tags.has_verified_identity(),
        "Invalid identifier or track position for {}",
        provider.name()
    );
    Ok(LookupOutcome::Matched(Box::new(tags)))
}

fn check_exit(status: ExitStatus, provider: Provider) -> Result<()> {
    match status.code() {
        Some(0) => Ok(()),
        Some(2) => Err(anyhow::Error::new(ProviderError::Unsupported).context(format!("This executable does not support the requested {} lookup. Select a compatible OneTagger CLI.", provider.name()))),
        Some(3) => Err(anyhow::Error::new(ProviderError::RateLimited).context(format!("{} asked OneTagger to pause. Try this provider again later.", provider.name()))),
        Some(4) if provider == Provider::Spotify => Err(anyhow::Error::new(ProviderError::AccountQuota)),
        Some(5) if provider.setup_hint().is_some() => Err(anyhow::Error::new(ProviderError::AccessDenied)),
        _ => bail!("OneTagger could not complete the {} lookup ({status}).", provider.name()),
    }
}

/// The caller runs this on the enrichment worker. All send/receive waits are
/// bounded independently of the deck, audio analysis and GUI threads.
pub(crate) fn lookup_provider(
    cli: &Path,
    artist: &str,
    title: &str,
    provider: Provider,
    cancel: &AtomicBool,
) -> Result<LookupOutcome> {
    lookup_with_timeout(cli, artist, title, provider, cancel, TIMEOUT)
}

fn lookup_with_timeout(
    cli: &Path,
    artist: &str,
    title: &str,
    provider: Provider,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<LookupOutcome> {
    ensure!(!cancel.load(Ordering::Relaxed), "Lookup cancelled");
    let request = Request {
        artist: artist.trim(),
        title: title.trim(),
    };
    ensure!(
        valid_query(request.artist, request.title),
        "A lookup requires an artist and title of up to 512 UTF-8 bytes each"
    );

    // stdin is already complete before spawning. An older CLI can exit during
    // argument parsing, and a stalled executable can never block a pipe write.
    let dir = tempfile::tempdir()?;
    let mut input = tempfile::tempfile_in(dir.path())?;
    serde_json::to_writer(&mut input, &request)?;
    input.write_all(b"\n")?;
    input.rewind()?;
    let mut cmd = cli_command(cli)?;
    cmd.args(["lookup", "--json"]);
    // Omitting the selector keeps the original MusicBrainz-only CLI compatible.
    if provider != Provider::MusicBrainz {
        cmd.args(["--provider", provider.cli_id()]);
    }
    cmd.current_dir(dir.path()).stdin(input);
    let (status, output) = bounded_output(cmd, cancel, timeout)?;
    check_exit(status, provider)?;
    decode(&output, &request, provider)
}

fn cli_command(cli: &Path) -> Result<Command> {
    ensure!(cli.is_absolute(), "Select the OneTagger CLI executable");
    // Windows may implicitly dispatch .cmd/.bat through cmd.exe.
    #[cfg(windows)]
    ensure!(
        cli.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
        "Select the OneTagger CLI .exe file"
    );
    let mut cmd = Command::new(cli);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    Ok(cmd)
}

fn bounded_output(
    mut cmd: Command,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<(ExitStatus, Vec<u8>)> {
    let mut child = cmd
        .spawn()
        .context("Could not start the selected OneTagger CLI")?;
    let stdout = child.stdout.take().expect("piped stdout");
    let (sender, receiver) = mpsc::channel();
    let waiter = std::thread::current();
    let started = Instant::now();
    let outcome = (|| -> Result<(ExitStatus, Vec<u8>)> {
        std::thread::Builder::new()
            .name("onetagger-reply".into())
            .spawn(move || {
                let mut bytes = Vec::new();
                let read = stdout
                    .take(MAX_REPLY_BYTES as u64 + 1)
                    .read_to_end(&mut bytes);
                let _ = sender.send(read.map(|_| bytes));
                waiter.unpark();
            })?;
        let mut bytes = None;
        loop {
            ensure!(!cancel.load(Ordering::Relaxed), "Lookup cancelled");
            ensure!(started.elapsed() < timeout, "OneTagger lookup timed out");
            if bytes.is_none() {
                match receiver.try_recv() {
                    Ok(result) => {
                        let result = result?;
                        ensure!(
                            result.len() <= MAX_REPLY_BYTES,
                            "OneTagger lookup reply exceeds 64 KiB"
                        );
                        bytes = Some(result);
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => {
                        bail!("OneTagger lookup reader stopped")
                    }
                }
            }
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Ok((status, Vec::new()));
                }
                if let Some(output) = bytes.take() {
                    return Ok((status, output));
                }
            }
            // EOF wakes the worker promptly. Keep a short bounded wait for cancellation
            // and for the child exit if it closed stdout before terminating.
            std::thread::park_timeout(
                Duration::from_millis(50).min(timeout.saturating_sub(started.elapsed())),
            );
        }
    })();
    // Covers timeout, cancellation, a reader/spawn error and an oversize reply.
    // try_wait already reaped successfully exited children.
    if outcome.is_err() {
        let _ = child.kill();
        child
            .wait()
            .context("Could not reap the OneTagger process")?;
    }
    outcome
}

#[derive(Deserialize)]
struct Adapter {
    id: String,
    configured: bool,
    #[serde(default)]
    lookup_delay_ms: Option<u64>,
}

#[derive(Deserialize)]
struct Capabilities {
    schema: u8,
    #[serde(default)]
    file_inspection: u32,
    providers: Vec<Adapter>,
}

fn legacy_providers(help: &str) -> Result<Vec<(Provider, bool)>> {
    ensure!(
        help.contains("lookup") && help.contains("--json") && help.contains("Usage:"),
        "Unrecognized OneTagger lookup help"
    );
    if !help.contains("--provider") {
        return Ok(vec![(Provider::MusicBrainz, true)]);
    }
    let list = help
        .split_once("[possible values:")
        .and_then(|(_, tail)| tail.split_once(']'))
        .map(|(list, _)| list)
        .context("This CLI did not list its catalog providers")?;
    let known: Vec<_> = Provider::ALL
        .into_iter()
        .filter(|p| list.split(',').any(|name| name.trim() == p.cli_id()))
        // Help lists compiled commands. It cannot verify account configuration.
        .map(|p| (p, p.setup_hint().is_none()))
        .collect();
    ensure!(!known.is_empty(), "No recognized lookup providers");
    Ok(known)
}

pub(crate) struct InstalledServices {
    pub(crate) providers: Vec<(Provider, bool)>,
    pub(crate) file_inspection: bool,
    pub(crate) lookup_delays: Vec<(Provider, Duration)>,
}

impl InstalledServices {
    pub(crate) fn lookup_delay(&self, provider: Provider) -> Duration {
        self.lookup_delays
            .iter()
            .find_map(|(p, delay)| (*p == provider).then_some(*delay))
            .unwrap_or_default()
    }
}

pub(crate) fn discover(cli: &Path) -> Result<InstalledServices> {
    let dir = tempfile::tempdir()?;
    let run = |args: &[&str]| {
        let mut cmd = cli_command(cli)?;
        cmd.args(args).current_dir(dir.path());
        bounded_output(cmd, &AtomicBool::new(false), Duration::from_secs(4))
    };
    let (status, data) = run(&["lookup-providers", "--json"])?;
    if status.code() == Some(2) {
        let (status, help) = run(&["lookup", "--help"])?;
        ensure!(
            status.success(),
            "This executable has no catalog lookup command"
        );
        return Ok(InstalledServices {
            providers: legacy_providers(std::str::from_utf8(&help)?)?,
            file_inspection: false,
            lookup_delays: Vec::new(),
        });
    }
    ensure!(status.success(), "Could not read the CLI provider list");
    let caps: Capabilities = serde_json::from_slice(&data)?;
    ensure!(
        caps.schema == 1 && caps.providers.len() <= 64,
        "Unsupported OneTagger provider list"
    );
    let mut known = Vec::new();
    let mut lookup_delays = Vec::new();
    for adapter in caps.providers {
        if let Some(p) = Provider::ALL.into_iter().find(|p| p.cli_id() == adapter.id) {
            ensure!(
                !known.iter().any(|(seen, _)| *seen == p),
                "Duplicate OneTagger provider"
            );
            known.push((p, adapter.configured));
            // Only these adapters advertise a guaranteed delay before every lookup's
            // first request. Keep the full host-side gap for legacy replies and any
            // providers that do not yet have this contract.
            if matches!(
                p,
                Provider::Itunes | Provider::ItunesGb | Provider::MusicBrainz | Provider::Deezer
            ) {
                if let Some(delay) = adapter
                    .lookup_delay_ms
                    .map(Duration::from_millis)
                    .filter(|delay| !delay.is_zero() && *delay <= p.gap())
                {
                    lookup_delays.push((p, delay));
                }
            }
        }
    }
    Ok(InstalledServices {
        providers: known,
        file_inspection: caps.file_inspection == 1,
        lookup_delays,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const ARTIST: &str = "L'Été & 東京";
    const TITLE: &str = "Café \"Blue\" (Dub Mix)";
    const MBID: &str = "5fb41d35-c38e-48de-98bf-c500d48bd33f";

    fn request() -> Request<'static> {
        Request {
            artist: ARTIST,
            title: TITLE,
        }
    }

    fn matched() -> Value {
        json!({"schema":1,"provider":"MusicBrainz","status":"matched","candidates":[{
            "recording_id":MBID,"artist":"l'été &   東京","title":"CAFÉ \"Blue\" (Dub Mix)",
            "genres":["House","house","Deep House"],"styles":[],"label":""}]})
    }

    #[test]
    fn specialist_catalogs_validate_recording_release_and_tag_scope() {
        let request = Request {
            artist: ARTIST,
            title: TITLE,
        };
        let candidate = json!({"artist":ARTIST, "title":TITLE, "track_id":"123", "release_id":"45",
            "genre_scope":"track", "genres":["House"], "styles":[], "label":""});
        let read = |provider: Provider, candidate: &Value| {
            let reply = json!({"schema":2,"provider":provider.name(),"status":"matched","candidates":[candidate]});
            decode(&serde_json::to_vec(&reply).unwrap(), &request, provider).map(matched_tags)
        };
        let mut jam = candidate.clone();
        jam["release_id"] = json!("");
        let single = read(Provider::Jamendo, &jam).unwrap();
        assert!(single.has_verified_identity());
        assert!(single.release_track().is_none());
        assert_eq!(
            single.source_url().as_deref(),
            Some("https://www.jamendo.com/track/123")
        );
        jam["release_id"] = json!("45");
        assert_eq!(
            read(Provider::Jamendo, &jam).unwrap().release_track(),
            Some("123")
        );
        jam["styles"] = json!(["Techno"]);
        assert!(read(Provider::Jamendo, &jam).is_err());
        let mut beat = candidate.clone();
        beat["styles"] = json!(["Deep House"]);
        beat["label"] = json!("Fixture label");
        beat["track_slug"] = json!("summer-dub");
        assert_eq!(
            read(Provider::Beatport, &beat)
                .unwrap()
                .source_url()
                .as_deref(),
            Some("https://www.beatport.com/track/summer-dub/123")
        );
        beat["track_slug"] = json!("../account");
        assert!(read(Provider::Beatport, &beat)
            .unwrap()
            .source_url()
            .is_none());
        beat["release_id"] = json!("catalog:45");
        assert!(read(Provider::Beatport, &beat).is_err());
        let mut spotify = json!({"artist":ARTIST,"title":TITLE,"track_id":"0123456789ABCDEFabcdef",
            "release_id":"abcdef0123456789ABCDEF","genre_scope":"none"});
        let song = read(Provider::Spotify, &spotify).unwrap();
        assert!(song.has_verified_identity() && song.genres.is_empty() && song.styles.is_empty());
        assert_eq!(
            song.source_url().as_deref(),
            Some("https://open.spotify.com/track/0123456789ABCDEFabcdef")
        );
        spotify["genres"] = json!(["artist genre"]);
        assert!(read(Provider::Spotify, &spotify).is_err());
        spotify["genres"] = json!([]);
        spotify["track_id"] = json!("0123456789AB/DEFabcdef");
        assert!(read(Provider::Spotify, &spotify).is_err());
        beat["release_id"] = json!("45");
        beat["title"] = json!("Original edition");
        assert!(read(Provider::Beatport, &beat).is_err());
    }

    fn matched_tags(outcome: LookupOutcome) -> MatchTags {
        match outcome {
            LookupOutcome::Matched(tags) => *tags,
            other => panic!("expected a verified match, got {other:?}"),
        }
    }

    fn parse(value: &Value) -> Result<LookupOutcome> {
        decode(
            &serde_json::to_vec(value)?,
            &request(),
            Provider::MusicBrainz,
        )
    }

    #[test]
    fn accepts_one_exact_recording_and_deduplicates_genres() {
        let tags = matched_tags(parse(&matched()).unwrap());
        assert_eq!(tags.genres, ["House", "Deep House"]);
        assert_eq!(tags.provider, PROVIDER);
        assert_eq!(tags.recording_id, MBID);
        assert_eq!(tags.matched_artist, "l'été &   東京");
        assert_eq!(tags.matched_title, "CAFÉ \"Blue\" (Dub Mix)");
        let mut empty = matched();
        empty["candidates"][0]["genres"] = json!([]);
        let identified = matched_tags(parse(&empty).unwrap());
        assert!(identified.has_verified_identity() && identified.genres.is_empty());
        let saved = serde_json::to_value(&identified).unwrap();
        assert_eq!(
            serde_json::from_value::<MatchTags>(saved).unwrap(),
            identified
        );
        for (status, expected) in [
            ("no_match", LookupOutcome::NoMatch),
            ("ambiguous", LookupOutcome::Ambiguous),
        ] {
            let reply = json!({"schema":1,"provider":PROVIDER,"status":status,"candidates":[]});
            assert_eq!(parse(&reply).unwrap(), expected);
        }
    }

    #[test]
    fn rejects_other_editions_ambiguous_success_and_unverified_responses() {
        for (field, value) in [
            ("recording_id", json!("bad-id")),
            (
                "recording_id",
                json!("00000000-0000-0000-0000-000000000000"),
            ),
            ("artist", json!("Other Artist")),
            ("title", json!("Café \"Blue\" (Radio Mix)")),
            ("release_id", json!("234")),
            ("track_id", json!("12")),
            ("genres", json!(["bad\nvalue"])),
            ("genres", json!(["house\n"])),
            ("genres", json!(vec!["house"; 65])),
        ] {
            let mut reply = matched();
            reply["candidates"][0][field] = value;
            assert!(parse(&reply).is_err(), "{field}");
        }
        let mut reply = matched();
        reply["candidates"]
            .as_array_mut()
            .unwrap()
            .push(matched()["candidates"][0].clone());
        assert!(parse(&reply).is_err());
        for (field, value) in [
            ("provider", json!("unknown")),
            ("schema", json!(2)),
            ("status", json!("partial")),
        ] {
            let mut reply = matched();
            reply[field] = value;
            assert!(parse(&reply).is_err());
        }
        assert!(decode(
            &vec![b' '; MAX_REPLY_BYTES + 1],
            &request(),
            Provider::MusicBrainz
        )
        .is_err());
    }

    #[test]
    fn store_evidence_keeps_the_id_and_scope_of_each_service() {
        for (provider, scope) in [
            (Provider::Itunes, "track"),
            (Provider::ItunesGb, "track"),
            (Provider::Deezer, "release"),
        ] {
            let bytes = |item: Value| {
                serde_json::to_vec(&json!({"schema":2,"provider":provider.name(),"status":"matched","candidates":[item]})).unwrap()
            };
            let candidate = json!({"artist":ARTIST,"title":TITLE,"track_id":"154","release_id":"28","genre_scope":scope,"genres":["House"]});
            let decode_item = |item| decode(&bytes(item), &request(), provider);
            let found = matched_tags(decode_item(candidate.clone()).unwrap());
            let mut untagged = candidate.clone();
            untagged["genres"] = json!([]);
            let identified = matched_tags(decode_item(untagged).unwrap());
            assert!(identified.has_verified_identity() && identified.genres.is_empty());
            assert_eq!(
                (&*identified.matched_artist, &*identified.matched_title),
                (ARTIST, TITLE)
            );
            let ambiguous =
                json!({"schema":2,"provider":provider.name(),"status":"ambiguous","candidates":[]});
            assert_eq!(
                decode(
                    &serde_json::to_vec(&ambiguous).unwrap(),
                    &request(),
                    provider
                )
                .unwrap(),
                LookupOutcome::Ambiguous
            );
            let mut invalid = ambiguous;
            invalid["candidates"] = json!([candidate.clone()]);
            assert!(decode(&serde_json::to_vec(&invalid).unwrap(), &request(), provider).is_err());
            assert_eq!(
                (
                    found.track_id.as_str(),
                    found.release_id.as_str(),
                    found.genre_scope.as_str()
                ),
                ("154", "28", scope)
            );
            assert!(found.recording_id.is_empty() && found.source_url().unwrap().contains("154"));
            for (key, value) in [
                ("release_id", "0"),
                ("track_id", "1/2"),
                ("genre_scope", "recording"),
                ("recording_id", MBID),
            ] {
                let mut bad = candidate.clone();
                bad[key] = json!(value);
                assert!(decode_item(bad).is_err(), "{key}");
            }
            assert!(decode(&bytes(candidate), &request(), Provider::MusicBrainz).is_err());
        }
    }

    #[test]
    fn discogs_release_position_and_uk_storefront_have_distinct_source_links() {
        let bytes = |item: Value| {
            serde_json::to_vec(
                &json!({"schema":2,"provider":"Discogs","status":"matched","candidates":[item]}),
            )
            .unwrap()
        };
        let item = json!({"artist":ARTIST,"title":TITLE,"release_id":"431","track_position":"B2",
            "genre_scope":"release","styles":["Deep House"],"label":"Fixture"});
        let found =
            matched_tags(decode(&bytes(item.clone()), &request(), Provider::Discogs).unwrap());
        assert!(found.has_verified_identity());
        assert_eq!(
            found.source_url().as_deref(),
            Some("https://www.discogs.com/release/431")
        );
        assert_eq!(
            (found.track_position.as_str(), found.styles[0].as_str()),
            ("B2", "Deep House")
        );
        for (k, v) in [
            ("track_id", "99"),
            ("track_position", ""),
            ("track_position", "B\n2"),
            ("release_id", "0001"),
            ("genre_scope", "track"),
        ] {
            let mut bad = item.clone();
            bad[k] = json!(v);
            assert!(decode(&bytes(bad), &request(), Provider::Discogs).is_err());
        }
        let uk = MatchTags {
            provider: "iTunes GB".into(),
            track_id: "41".into(),
            release_id: "7".into(),
            ..Default::default()
        };
        assert_eq!(
            uk.source_url().as_deref(),
            Some("https://music.apple.com/gb/album/7?i=41")
        );
    }

    #[test]
    fn older_source_rows_keep_their_release_without_inventing_an_artist_credit() {
        let old: MatchTags = serde_json::from_value(json!({
            "provider":"Deezer", "track_id":"18", "release_id":"7", "genre_scope":"release", "genres":["House"]
        })).unwrap();
        assert!(old.matched_artist.is_empty() && old.matched_title.is_empty());
        assert!(!old.has_verified_identity());
        assert_eq!(old.release_track(), Some("18"));
        let mut partial = MatchTags {
            matched_artist: "Artist".into(),
            ..old
        };
        assert!(!partial.has_verified_identity());
        partial.matched_title = "Full Title (Edit)".into();
        assert!(partial.has_verified_identity());
        partial.release_id = "0".into();
        assert!(!partial.has_verified_identity() && partial.release_track().is_none());
    }

    #[cfg(unix)]
    fn helper(directory: &Path, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join("cli with spaces");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[cfg(unix)]
    pub(super) const STALLED_CLI: &str = r#"cat > /dev/null || exit 1
: > "$0.ready" || exit 1
exec sleep 30"#;

    #[cfg(unix)]
    pub(super) fn cancel_when_cli_is_ready(cli: &Path, cancel: &AtomicBool) {
        let ready = cli.with_extension("ready");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let started = ready.is_file();
        cancel.store(true, Ordering::Release);
        assert!(
            started,
            "Fake OneTagger CLI did not receive the request: {cli:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn discovery_reads_local_capabilities_or_the_older_lookup_help() {
        let temp = tempfile::tempdir().unwrap();
        let cli = helper(
            temp.path(),
            r#"test "$1 $2" = 'lookup-providers --json' || exit 9
echo '{"schema":1,"file_inspection":1,"providers":[{"id":"itunes-gb","configured":true,"lookup_delay_ms":3000},{"id":"discogs","configured":false,"lookup_delay_ms":1000},{"id":"deezer","configured":true,"lookup_delay_ms":1500},{"id":"musicbrainz","configured":true}]}'"#,
        );
        let caps = discover(&cli).unwrap();
        assert!(caps.file_inspection);
        assert_eq!(
            caps.lookup_delay(Provider::ItunesGb),
            Duration::from_secs(3)
        );
        for provider in [
            Provider::Itunes,
            Provider::Discogs,
            Provider::Deezer,
            Provider::MusicBrainz,
        ] {
            assert_eq!(caps.lookup_delay(provider), Duration::ZERO);
        }
        assert_eq!(
            caps.providers,
            [
                (Provider::ItunesGb, true),
                (Provider::Discogs, false),
                (Provider::Deezer, true),
                (Provider::MusicBrainz, true)
            ]
        );
        let cli = helper(
            temp.path(),
            r#"test "$1" = 'lookup-providers' && exit 2
test "$1 $2" = 'lookup --help' || exit 9
echo 'Usage: onetagger-cli lookup --json --provider <PROVIDER> [possible values: musicbrainz, itunes, deezer]'"#,
        );
        assert_eq!(
            {
                let caps = discover(&cli).unwrap();
                assert!(!caps.file_inspection);
                assert!(caps.lookup_delays.is_empty());
                caps.providers
            },
            [
                (Provider::MusicBrainz, true),
                (Provider::Itunes, true),
                (Provider::Deezer, true)
            ]
        );
        assert_eq!(
            legacy_providers("Usage: onetagger-cli lookup --json").unwrap(),
            [(Provider::MusicBrainz, true)]
        );
        assert_eq!(
            legacy_providers(
                "Usage: onetagger-cli lookup --json --provider [possible values: deezer, beatport]"
            )
            .unwrap(),
            [(Provider::Deezer, true), (Provider::Beatport, false)]
        );
        assert!(legacy_providers("Usage: something else").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn passes_only_unicode_metadata_on_stdin_to_the_selected_command() {
        let temp = tempfile::tempdir().unwrap();
        let payload = Request {
            artist: "DJ `test` $(test) & 音楽",
            title: TITLE,
        };
        let mut reply = matched();
        reply["candidates"][0]["artist"] = json!(payload.artist);
        let cli = helper(temp.path(), &format!(
            "test \"$#\" = 2 && test \"$1\" = lookup && test \"$2\" = --json || exit 9\ncat > \"$0.input\"\ncat <<'END_JSON'\n{}\nEND_JSON", reply));
        let tags = matched_tags(
            lookup_provider(
                &cli,
                payload.artist,
                payload.title,
                Provider::MusicBrainz,
                &AtomicBool::new(false),
            )
            .unwrap(),
        );
        assert_eq!(tags.genres.len(), 2);
        let input: Value = serde_json::from_slice(
            &std::fs::read(temp.path().join("cli with spaces.input")).unwrap(),
        )
        .unwrap();
        assert_eq!(input, serde_json::to_value(payload).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn catalog_provider_is_explicit_and_query_contains_only_artist_and_title() {
        let dir = tempfile::tempdir().unwrap();
        for provider in Provider::ALL
            .into_iter()
            .filter(|p| *p != Provider::MusicBrainz)
        {
            let reply =
                json!({"schema":2,"provider":provider.name(),"status":"no_match","candidates":[]});
            let script = format!(
                r#"test "$#" = 4 && test "$1" = lookup && test "$2" = --json && test "$3" = --provider && test "$4" = {} || exit 9
cat > "$0.input"
echo '{}'"#,
                provider.cli_id(),
                reply
            );
            let result = lookup_provider(
                &helper(dir.path(), &script),
                ARTIST,
                TITLE,
                provider,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(result, LookupOutcome::NoMatch);
            let input: Value = serde_json::from_slice(
                &std::fs::read(dir.path().join("cli with spaces.input")).unwrap(),
            )
            .unwrap();
            assert_eq!(input, serde_json::to_value(request()).unwrap());
        }
    }

    #[cfg(unix)]
    #[test]
    fn lookup_reports_only_account_failures_supported_by_the_selected_service() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        for (code, provider, expected) in [
            (4, Provider::Spotify, Some(ProviderError::AccountQuota)),
            (4, Provider::Jamendo, None),
            (5, Provider::Beatport, Some(ProviderError::AccessDenied)),
            (5, Provider::Jamendo, Some(ProviderError::AccessDenied)),
            (5, Provider::Spotify, Some(ProviderError::AccessDenied)),
            (5, Provider::Itunes, None),
        ] {
            let cli = helper(dir.path(), &format!("cat >/dev/null\nexit {code}"));
            let err = lookup_provider(&cli, ARTIST, TITLE, provider, &cancel).unwrap_err();
            assert_eq!(err.downcast_ref::<ProviderError>().copied(), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn unsupported_cli_throttling_timeout_and_cancel_keep_distinct_messages() {
        let temp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        for (body, reason) in [
            ("exit 2", "does not support"),
            ("exit 3", "asked OneTagger to pause"),
            ("yes x | head -c 70000", "exceeds 64 KiB"),
            ("exit 1", "could not complete"),
        ] {
            let err = lookup_provider(
                &helper(temp.path(), body),
                ARTIST,
                TITLE,
                Provider::MusicBrainz,
                &cancel,
            )
            .unwrap_err();
            assert!(err.to_string().contains(reason), "{err}");
        }
        let cli = helper(temp.path(), "exec sleep 30");
        assert!(lookup_with_timeout(
            &cli,
            ARTIST,
            TITLE,
            Provider::MusicBrainz,
            &cancel,
            Duration::from_millis(100)
        )
        .unwrap_err()
        .to_string()
        .contains("timed out"));
        let cli = helper(temp.path(), STALLED_CLI);
        std::thread::scope(|scope| {
            scope.spawn(|| cancel_when_cli_is_ready(&cli, &cancel));
            assert!(
                lookup_provider(&cli, ARTIST, TITLE, Provider::MusicBrainz, &cancel)
                    .unwrap_err()
                    .to_string()
                    .contains("cancelled")
            );
        });
    }
}
