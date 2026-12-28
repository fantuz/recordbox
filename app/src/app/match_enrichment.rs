//! Optional provider evidence belongs to the private catalog. The worker only sees
//! the chosen artist/title; the UI applies replies to their original catalog rows.
use super::{
    lookup_query::{
        agrees_with_evidence, review_query, LookupChoice, LookupCounts, LookupQuery, SkipLookup,
    },
    App,
};
use crate::{
    db::Db,
    model::Track,
    onetagger::{LookupOutcome, MatchTags, Provider, ProviderError},
};
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub(crate) const MATCH_LOOKUP_LIMIT: usize = 100;
const SAVE_RETRY: Duration = Duration::from_millis(150);
const SAVE_DEADLINE: Duration = Duration::from_secs(5);
const CANCEL_DRAIN_PER_FRAME: usize = 128;
const MAX_ACTIVE_LOOKUPS: usize = 4;
const LOOKUP_WAIT: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Identity {
    pub(crate) id: i64,
    pub(crate) path: String,
    artist: String,
    title: String,
    mix_name: String,
}

pub(crate) fn edition_title(title: &str, mix: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        return String::new();
    }
    let mix = mix.trim();
    let mix = mix
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .or_else(|| mix.strip_prefix('[').and_then(|s| s.strip_suffix(']')))
        .unwrap_or(mix)
        .trim();
    if mix.is_empty() {
        return title.to_owned();
    }
    let lower = title.to_lowercase();
    let qualifier = mix.to_lowercase();
    if lower.contains(&format!("({qualifier})"))
        || lower.contains(&format!("[{qualifier}]"))
        || [" - ", " – ", " — "]
            .iter()
            .any(|sep| lower.ends_with(&format!("{sep}{qualifier}")))
    {
        title.to_owned()
    } else {
        format!("{title} ({mix})")
    }
}

impl Identity {
    pub(crate) fn new(t: &Track) -> Self {
        Self {
            id: t.id,
            path: t.path.clone(),
            artist: t.artist.clone(),
            title: t.title.clone(),
            mix_name: t.mix_name.clone(),
        }
    }

    pub(crate) fn matches(&self, t: &Track) -> bool {
        self.id == t.id
            && self.artist == t.artist
            && self.title == t.title
            && self.mix_name == t.mix_name
            && self.path == t.path
    }

    /// Guard the catalog identity and merge from the current database snapshot.
    /// Concurrent writers to the same library can fill different sources in either order.
    fn save(
        &self,
        db: &mut Db,
        provider: Provider,
        tags: &MatchTags,
    ) -> Result<Option<(Vec<MatchTags>, bool)>> {
        anyhow::ensure!(
            tags.provider == provider.name(),
            "Lookup returned a different provider"
        );
        let tx = db
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let ok: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tracks
            WHERE id=?1 AND path=?2 AND artist=?3 AND title=?4 AND mix_name=?5)",
            rusqlite::params![self.id, self.path, self.artist, self.title, self.mix_name],
            |r| r.get(0),
        )?;
        if !ok {
            return Ok(None);
        }
        let mut existing = load_evidence(&tx, Some(self.id))?
            .remove(&self.id)
            .map(|(_, tags)| tags)
            .unwrap_or_default();
        if tags.has_verified_identity()
            && !agrees_with_evidence(
                &existing,
                &tags.matched_artist,
                &tags.matched_title,
                &self.artist,
                &self.title,
                &self.mix_name,
            )
        {
            return Ok(None);
        }
        if has_provider(&existing, provider) {
            tx.commit()?;
            return Ok(Some((existing, false)));
        }
        let json = serde_json::to_string(tags)?;
        if provider == Provider::MusicBrainz {
            // Older versions continue to read their original single-source row.
            tx.execute(
                "INSERT INTO match_enrichment(track_id,path,artist,title,mix_name,evidence)
                VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(track_id) DO UPDATE SET
                path=excluded.path, artist=excluded.artist, title=excluded.title,
                mix_name=excluded.mix_name, evidence=excluded.evidence",
                rusqlite::params![
                    self.id,
                    self.path,
                    self.artist,
                    self.title,
                    self.mix_name,
                    json
                ],
            )?;
        } else {
            tx.execute("INSERT INTO match_enrichment_sources(track_id,path,artist,title,mix_name,evidence,provider)
                VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(track_id,provider) DO UPDATE SET
                path=excluded.path, artist=excluded.artist, title=excluded.title,
                mix_name=excluded.mix_name, evidence=excluded.evidence",
                rusqlite::params![self.id, self.path, self.artist, self.title, self.mix_name, json, provider.name()])?;
        }
        tx.commit()?;
        existing.push(tags.clone());
        Ok(Some((existing, true)))
    }

    /// A second recordbox process can hold the WAL writer lock. Never run the
    /// connection's usual busy wait on the deck UI, or change it for other work.
    fn save_without_wait(
        &self,
        db: &mut Db,
        provider: Provider,
        tags: &MatchTags,
    ) -> Result<Option<(Vec<MatchTags>, bool)>> {
        let timeout_ms: u32 = db
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        db.conn.busy_timeout(Duration::ZERO)?;
        let result = self.save(db, provider, tags);
        db.conn
            .busy_timeout(Duration::from_millis(u64::from(timeout_ms)))?;
        result
    }
}

type Evidence = HashMap<i64, (Identity, Vec<MatchTags>)>;

fn has_provider(tags: &[MatchTags], provider: Provider) -> bool {
    tags.iter().any(|row| row.provider == provider.name())
}

struct Request {
    key: Identity,
    missing: Vec<Provider>,
    query: LookupQuery,
}

fn selected_query(
    t: &Track,
    sources: &[Provider],
    cached: Option<&(Identity, Vec<MatchTags>)>,
    choice: Option<&LookupChoice>,
) -> Result<Request, SkipLookup> {
    let saved = cached
        .filter(|(key, _)| key.matches(t))
        .map_or(&[][..], |(_, tags)| tags.as_slice());
    let query = review_query(Some(t), sources, saved, choice)?;
    let missing = sources
        .iter()
        .copied()
        .filter(|p| !has_provider(saved, *p))
        .collect();
    Ok(Request {
        key: Identity::new(t),
        missing,
        query,
    })
}

fn load_evidence(conn: &rusqlite::Connection, id: Option<i64>) -> Result<Evidence> {
    let mut sql = String::from("SELECT e.track_id,e.path,e.artist,e.title,e.mix_name,e.evidence,e.provider
        FROM (SELECT track_id,path,artist,title,mix_name,evidence,'MusicBrainz' AS provider FROM match_enrichment
        UNION ALL SELECT track_id,path,artist,title,mix_name,evidence,provider FROM match_enrichment_sources) e
        JOIN tracks t ON t.id=e.track_id AND e.path=t.path AND e.artist=t.artist AND e.title=t.title AND e.mix_name=t.mix_name");
    if id.is_some() {
        sql.push_str(" WHERE e.track_id=?1");
    }
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(id))?;
    let mut out: Evidence = HashMap::new();
    while let Some(row) = rows.next()? {
        let Ok(source) = row.get_ref(6)?.as_str() else {
            continue;
        };
        let Ok(json) = row.get_ref(5)?.as_str() else {
            continue;
        };
        let Ok(mut tags) = serde_json::from_str::<MatchTags>(json) else {
            continue;
        };
        if tags.provider.is_empty() && source == Provider::MusicBrainz.name() {
            tags.provider = source.to_owned();
        }
        if tags.provider != source
            || !Provider::ALL.iter().any(|p| p.name() == source)
            || (tags.genres.is_empty()
                && tags.styles.is_empty()
                && tags.label.is_empty()
                && !tags.has_verified_identity())
        {
            continue;
        }
        let key = Identity {
            id: row.get(0)?,
            path: row.get(1)?,
            artist: row.get(2)?,
            title: row.get(3)?,
            mix_name: row.get(4)?,
        };
        out.entry(key.id)
            .or_insert_with(|| (key, Vec::new()))
            .1
            .push(tags);
    }
    Ok(out)
}

enum Event {
    Started(Provider, String),
    Hit(Identity, Provider, MatchTags),
    Checked(usize),
    Paused(Provider, String),
    End(Report),
}

struct Worker {
    rx: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    discarded: bool,
}

impl Worker {
    fn stop(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    fn next_event(&self, cancelled: bool) -> Result<Event, mpsc::TryRecvError> {
        let mut event = self.rx.try_recv();
        if cancelled {
            // Duplicate rows can have a whole batch of pending hits. These can
            // be discarded immediately. Preserve the report and yield on empty.
            for _ in 1..CANCEL_DRAIN_PER_FRAME {
                if !matches!(&event, Ok(e) if !matches!(e, Event::End(_))) {
                    break;
                }
                event = self.rx.try_recv();
            }
        }
        event
    }
}

#[derive(Default)]
pub(super) struct Enrichment {
    evidence: Evidence,
    worker: Option<Worker>,
    pending_save: Option<PendingSave>,
    status: String,
    total: usize,
    checked: usize,
    saved: usize,
    selection: LookupCounts,
    cached: [usize; Provider::ALL.len()],
    stale: usize,
    sources: Vec<Provider>,
    review_ids: Vec<i64>,
    outcomes: TrackReports,
    error: Option<String>,
}

impl Drop for Enrichment {
    fn drop(&mut self) {
        // Allow the CLI adapter to terminate/reap its child before the application exits.
        if let Some(worker) = self.worker.take() {
            worker.stop();
            let _ = worker.thread.join();
        }
    }
}

// Each provider has its own pacing gate within this process. The gap starts on
// completion, including when the CLI fetched a second resource for a release.
static LAST_FINISHED: [Mutex<Option<Instant>>; Provider::ALL.len()] =
    [const { Mutex::new(None) }; Provider::ALL.len()];

#[derive(Default)]
struct ProviderStats {
    hits: usize,
    misses: usize,
    ambiguous: usize,
    no_tags: usize,
    skipped: usize,
    paused: Option<String>,
}

struct PendingSave {
    key: Identity,
    provider: Provider,
    tags: MatchTags,
    retry_at: Instant,
    expires: Instant,
}

impl PendingSave {
    fn new(key: Identity, provider: Provider, tags: MatchTags) -> Self {
        let now = Instant::now();
        Self {
            key,
            provider,
            tags,
            retry_at: now,
            expires: now + SAVE_DEADLINE,
        }
    }
}
fn provider_index(provider: Provider) -> usize {
    Provider::ALL
        .iter()
        .position(|p| *p == provider)
        .expect("registered provider")
}

struct ProviderTurn<'a>(std::sync::MutexGuard<'a, Option<Instant>>);
impl Drop for ProviderTurn<'_> {
    fn drop(&mut self) {
        *self.0 = Some(Instant::now());
    }
}

enum Turn<T> {
    Ready(T),
    Wait(Duration),
}

fn provider_turn(last: &Mutex<Option<Instant>>, gap: Duration) -> Turn<ProviderTurn<'_>> {
    let slot = match last.try_lock() {
        Ok(slot) => slot,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return Turn::Wait(Duration::from_millis(100)),
    };
    let remaining = slot
        .map(|t| gap.saturating_sub(t.elapsed()))
        .unwrap_or_default();
    if remaining.is_zero() {
        Turn::Ready(ProviderTurn(slot))
    } else {
        Turn::Wait(remaining)
    }
}

#[derive(Default)]
struct TrackReports(HashMap<i64, (Identity, LookupQuery, Vec<(Provider, &'static str)>)>);

impl TrackReports {
    fn record(&mut self, group: &[Request], provider: Provider, outcome: &'static str) {
        for req in group.iter().filter(|req| req.missing.contains(&provider)) {
            let row = self
                .0
                .entry(req.key.id)
                .or_insert_with(|| (req.key.clone(), req.query.clone(), Vec::new()));
            row.2.push((provider, outcome));
        }
    }
}

struct Report {
    tracks: TrackReports,
    stats: Vec<ProviderStats>,
    attempted_tracks: usize,
    blocked_tracks: usize,
}

#[derive(Default)]
struct LookupSlots {
    running: Mutex<usize>,
    available: Condvar,
}

struct LookupSlot<'a>(&'a LookupSlots);

impl LookupSlots {
    fn acquire(&self, cancel: &AtomicBool) -> Option<LookupSlot<'_>> {
        let mut running = self.running.lock().unwrap();
        while *running == MAX_ACTIVE_LOOKUPS && !cancel.load(Ordering::Acquire) {
            (running, _) = self.available.wait_timeout(running, LOOKUP_WAIT).unwrap();
        }
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        *running += 1;
        Some(LookupSlot(self))
    }
}

impl Drop for LookupSlot<'_> {
    fn drop(&mut self) {
        *self.0.running.lock().unwrap() -= 1;
        self.0.available.notify_one();
    }
}

enum LaneEvent {
    Started(usize, Provider),
    Finished(usize, Provider, LaneOutcome),
}

enum LaneOutcome {
    Lookup(Result<LookupOutcome>),
    Skipped { shared_quota: bool },
}

fn run_lane<T>(
    groups: &[Vec<Request>],
    lane: &[Provider],
    cancel: &AtomicBool,
    slots: &LookupSlots,
    send: mpsc::Sender<LaneEvent>,
    reserve: impl Fn(Provider) -> Turn<T>,
    lookup: impl Fn(Provider, &str, &str) -> Result<LookupOutcome>,
) {
    let mut paused = HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        let query = &group[0].query;
        for &provider in lane {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            if !group.iter().any(|r| r.missing.contains(&provider)) {
                continue;
            }
            let outcome = if let Some(&shared_index) = paused.get(&provider) {
                LaneOutcome::Skipped {
                    shared_quota: shared_index == Some(index),
                }
            } else {
                let turn = loop {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    match reserve(provider) {
                        Turn::Ready(turn) => break turn,
                        Turn::Wait(delay) => thread::park_timeout(delay.min(LOOKUP_WAIT)),
                    }
                };
                // A service waiting on its own cooldown holds no global slot.
                let Some(slot) = slots.acquire(cancel) else {
                    return;
                };
                if send.send(LaneEvent::Started(index, provider)).is_err() {
                    return;
                }
                let result = lookup(provider, &query.artist, &query.title);
                drop(turn);
                drop(slot);
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                if let Err(error) = &result {
                    paused.insert(provider, None);
                    if matches!(
                        error.downcast_ref::<ProviderError>(),
                        Some(ProviderError::RateLimited)
                    ) {
                        for &other in lane.iter().filter(|&&p| p != provider) {
                            paused.insert(other, Some(index));
                        }
                    }
                }
                LaneOutcome::Lookup(result)
            };
            if send
                .send(LaneEvent::Finished(index, provider, outcome))
                .is_err()
            {
                return;
            }
        }
    }
}

fn run_batch<T>(
    requests: Vec<Request>,
    sources: &[Provider],
    cancel: &AtomicBool,
    mut send: impl FnMut(Event) -> bool,
    reserve: impl Fn(Provider) -> Turn<T> + Sync,
    lookup: impl Fn(Provider, &str, &str) -> Result<LookupOutcome> + Sync,
) {
    let mut groups: Vec<Vec<Request>> = Vec::new();
    let mut index = HashMap::new();
    for req in requests {
        let i = *index
            .entry((req.query.artist.clone(), req.query.title.clone()))
            .or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
        groups[i].push(req);
    }
    let mut lanes: Vec<Vec<Provider>> = Vec::new();
    for &provider in sources {
        if !groups
            .iter()
            .flatten()
            .any(|r| r.missing.contains(&provider))
        {
            continue;
        }
        if let Some(lane) = lanes
            .iter_mut()
            .find(|lane| lane[0].request_budget() == provider.request_budget())
        {
            lane.push(provider);
        } else {
            lanes.push(vec![provider]);
        }
    }
    let mut remaining: Vec<_> = groups
        .iter()
        .map(|group| {
            sources
                .iter()
                .filter(|p| group.iter().any(|r| r.missing.contains(p)))
                .count()
        })
        .collect();
    let mut stats: Vec<ProviderStats> = Provider::ALL
        .iter()
        .map(|_| ProviderStats::default())
        .collect();
    let mut tracks = TrackReports::default();
    let mut attempted = HashSet::new();
    let mut blocked = 0;
    let slots = LookupSlots::default();
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        for lane in &lanes {
            let (groups, slots, reserve, lookup, tx) =
                (&groups, &slots, &reserve, &lookup, tx.clone());
            scope.spawn(move || run_lane(groups, lane, cancel, slots, tx, reserve, lookup));
        }
        drop(tx);
        let mut deliver = |event| {
            if send(event) {
                return true;
            }
            // The UI has gone away. Ensure any active children also terminate.
            cancel.store(true, Ordering::Release);
            false
        };
        'batch: for event in rx {
            let (index, provider, outcome) = match event {
                LaneEvent::Started(index, provider) => {
                    let group = &groups[index];
                    attempted.extend(
                        group
                            .iter()
                            .filter(|r| r.missing.contains(&provider))
                            .map(|r| r.key.id),
                    );
                    let query = &group[0].query;
                    if !cancel.load(Ordering::Acquire)
                        && !deliver(Event::Started(
                            provider,
                            format!("{} · {}", query.artist, query.title),
                        ))
                    {
                        break;
                    }
                    continue;
                }
                LaneEvent::Finished(index, provider, outcome) => (index, provider, outcome),
            };
            if cancel.load(Ordering::Acquire) {
                continue;
            }
            let group = &groups[index];
            let stat = &mut stats[provider_index(provider)];
            match outcome {
                LaneOutcome::Skipped { shared_quota } => {
                    stat.skipped += 1;
                    tracks.record(
                        group,
                        provider,
                        if shared_quota {
                            "Skipped because this storefront shares the paused service quota"
                        } else {
                            "Skipped while this service was paused"
                        },
                    );
                }
                LaneOutcome::Lookup(Ok(LookupOutcome::Matched(tags))) => {
                    tracks.record(group, provider, "Exact recording identified");
                    stat.hits += 1;
                    if tags.genres.is_empty() && tags.styles.is_empty() && tags.label.is_empty() {
                        stat.no_tags += 1;
                    }
                    for req in group.iter().filter(|r| r.missing.contains(&provider)) {
                        if cancel.load(Ordering::Acquire)
                            || !deliver(Event::Hit(
                                req.key.clone(),
                                provider,
                                tags.as_ref().clone(),
                            ))
                        {
                            break 'batch;
                        }
                    }
                }
                LaneOutcome::Lookup(Ok(LookupOutcome::NoMatch)) => {
                    stat.misses += 1;
                    tracks.record(group, provider, "No exact recording found");
                }
                LaneOutcome::Lookup(Ok(LookupOutcome::Ambiguous)) => {
                    stat.ambiguous += 1;
                    tracks.record(group, provider, "Multiple possible recordings or editions");
                }
                LaneOutcome::Lookup(Err(error)) => {
                    let reason = match error.downcast_ref::<ProviderError>() {
                        Some(ProviderError::RateLimited) => "rate limited".to_owned(),
                        Some(ProviderError::AccountQuota) => {
                            "application quota exhausted".to_owned()
                        }
                        Some(ProviderError::AccessDenied) => {
                            "access denied. Check the application credentials and permissions"
                                .to_owned()
                        }
                        Some(ProviderError::Unsupported) => {
                            "unsupported by this OneTagger CLI".to_owned()
                        }
                        _ => error.to_string(),
                    };
                    tracks.record(
                        group,
                        provider,
                        match error.downcast_ref::<ProviderError>() {
                            Some(ProviderError::RateLimited) => "Service rate limit reached",
                            Some(ProviderError::AccountQuota) => {
                                "Configured application quota exhausted"
                            }
                            Some(ProviderError::AccessDenied) => {
                                "Access denied. Check the provider credentials and permissions."
                            }
                            _ => "Service unavailable for this lookup",
                        },
                    );
                    stat.paused = Some(reason.clone());
                    if matches!(
                        error.downcast_ref::<ProviderError>(),
                        Some(ProviderError::RateLimited)
                    ) {
                        // Both storefronts share Apple's quota. Each lane applies the
                        // pause before issuing any subsequent request in that budget.
                        for &other in sources.iter().filter(|&&p| {
                            p != provider && p.request_budget() == provider.request_budget()
                        }) {
                            stats[provider_index(other)].paused = Some(reason.clone());
                        }
                    }
                    if !deliver(Event::Paused(provider, reason)) {
                        break;
                    }
                }
            }
            remaining[index] -= 1;
            // A fast catalog may have moved to a later track. A track only counts
            // as finished when all of its requested sources have resolved or paused.
            if remaining[index] == 0 {
                blocked += group
                    .iter()
                    .filter(|r| !attempted.contains(&r.key.id))
                    .count();
                if !deliver(Event::Checked(group.len())) {
                    break;
                }
            }
        }
    });
    for (_, _, outcomes) in tracks.0.values_mut() {
        outcomes.sort_by_key(|(provider, _)| sources.iter().position(|p| p == provider));
    }
    send(Event::End(Report {
        tracks,
        stats,
        attempted_tracks: attempted.len(),
        blocked_tracks: blocked,
    }));
}

fn counted(count: usize, singular: &str, plural: &str) -> String {
    let noun = if count == 1 { singular } else { plural };
    format!("{count} {noun}")
}

impl App {
    pub(crate) fn match_tags(&self, id: i64) -> &[MatchTags] {
        self.match_enrichment
            .evidence
            .get(&id)
            .filter(|(key, _)| self.track(id).is_some_and(|t| key.matches(t)))
            .map_or(&[], |(_, tags)| tags.as_slice())
    }

    pub(super) fn reload_match_evidence(&mut self) {
        match load_evidence(&self.db.conn, None) {
            Ok(evidence) => self.match_enrichment.evidence = evidence,
            Err(e) => {
                self.match_enrichment.evidence.clear();
                self.match_enrichment.status =
                    format!("Could not load saved OneTagger matches. {e}");
            }
        }
        self.ext.panel_cache = [None, None];
    }

    pub(crate) fn match_enrichment_running(&self) -> bool {
        self.match_enrichment
            .worker
            .as_ref()
            .is_some_and(|w| !w.discarded)
    }
    pub(crate) fn last_track_lookup(
        &self,
        t: &Track,
    ) -> Option<(&LookupQuery, &[(Provider, &'static str)])> {
        let (key, query, outcomes) = self.match_enrichment.outcomes.0.get(&t.id)?;
        key.matches(t).then_some((query, outcomes.as_slice()))
    }

    pub(crate) fn match_review_ids(&self) -> &[i64] {
        &self.match_enrichment.review_ids
    }
    pub(crate) fn match_enrichment_status(&self) -> &str {
        &self.match_enrichment.status
    }

    /// Called on the UI thread before replacing the catalog. All writes run on
    /// this thread, so abandoning old replies here also fences out later writes.
    pub(crate) fn reset_match_enrichment(&mut self) {
        if let Some(worker) = &mut self.match_enrichment.worker {
            worker.stop();
            worker.discarded = true;
        }
        self.match_enrichment.pending_save = None;
        self.match_enrichment.status.clear();
        self.match_enrichment.review_ids.clear();
        self.match_enrichment.outcomes.0.clear();
        self.dialogs.match_lookup = None;
    }

    pub(crate) fn cancel_match_enrichment(&mut self) {
        if let Some(worker) = self
            .match_enrichment
            .worker
            .as_ref()
            .filter(|w| !w.discarded)
        {
            worker.stop();
            self.match_enrichment.pending_save = None;
            self.match_enrichment.status = "Stopping OneTagger lookup…".into();
        }
    }

    /// Ask the CLI to reap its children and let the quit UI wait for it between frames.
    pub(crate) fn stop_lookup_for_close(&mut self) -> bool {
        let e = &mut self.match_enrichment;
        let Some(worker) = &mut e.worker else {
            return false;
        };
        worker.stop();
        e.pending_save = None;
        if worker.thread.is_finished() {
            e.worker.take();
            e.status = "OneTagger lookup stopped.".into();
            false
        } else {
            worker.discarded = true;
            e.status = "Stopping OneTagger lookup…".into();
            true
        }
    }

    pub(crate) fn queue_match_enrichment(
        &mut self,
        ids: &[i64],
        cli: &Path,
        providers: &[Provider],
        approved: &HashMap<i64, LookupChoice>,
    ) {
        if let Some(worker) = &self.match_enrichment.worker {
            self.toast(if worker.discarded {
                "The previous lookup is stopping. Try again in a moment."
            } else {
                "A OneTagger lookup is already running."
            });
            return;
        }
        if ids.len() > MATCH_LOOKUP_LIMIT {
            let msg = format!("Choose up to {MATCH_LOOKUP_LIMIT} tracks for one OneTagger lookup.");
            self.match_enrichment.status = msg.clone();
            self.toast(msg);
            return;
        }

        let mut sources = Vec::new();
        for &provider in providers {
            if !sources.contains(&provider) {
                sources.push(provider);
            }
        }
        if sources.is_empty() {
            self.match_enrichment.status = "Choose a lookup provider.".into();
            return;
        }
        let mut seen = HashSet::new();
        let mut selection = LookupCounts::default();
        let mut cached = [0; Provider::ALL.len()];
        let mut requests = Vec::new();
        self.match_enrichment.review_ids.clear();
        self.match_enrichment.outcomes.0.clear();
        for &id in ids {
            if !seen.insert(id) {
                continue;
            }
            self.match_enrichment.review_ids.push(id);
            for &p in &sources {
                if has_provider(self.match_tags(id), p) {
                    cached[provider_index(p)] += 1;
                }
            }
            let query = self.track(id).ok_or(SkipLookup::Removed).and_then(|t| {
                selected_query(
                    t,
                    &sources,
                    self.match_enrichment.evidence.get(&id),
                    approved.get(&id),
                )
            });
            selection.record(&query);
            if let Ok(query) = query {
                requests.push(query);
            }
        }
        if requests.is_empty() {
            let msg = selection.summary();
            self.match_enrichment.status = msg.clone();
            self.toast(msg);
            return;
        }

        let total = requests.len();
        let cli = cli.to_owned();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let ctx = self.ctx.clone();
        let selected = sources.clone();
        let gaps = Provider::ALL.map(|provider| {
            provider
                .gap()
                .saturating_sub(self.dialogs.lookup_services.lookup_delay(provider))
        });
        match thread::Builder::new()
            .name("onetagger-lookup".into())
            .spawn(move || {
                run_batch(
                    requests,
                    &selected,
                    &flag,
                    |event| {
                        let delivered = tx.send(event).is_ok();
                        ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
                        delivered
                    },
                    |p| {
                        provider_turn(
                            &LAST_FINISHED[provider_index(p.request_budget())],
                            gaps[provider_index(p)],
                        )
                    },
                    |p, artist, title| {
                        crate::onetagger::lookup_provider(&cli, artist, title, p, &flag)
                    },
                );
            }) {
            Ok(thread) => {
                let e = &mut self.match_enrichment;
                e.worker = Some(Worker {
                    rx,
                    cancel,
                    thread,
                    discarded: false,
                });
                e.status = format!(
                    "OneTagger lookup queued for {}.",
                    counted(total, "track", "tracks")
                );
                e.total = total;
                e.saved = 0;
                e.checked = 0;
                e.selection = selection;
                e.sources = sources;
                e.cached = cached;
                e.stale = 0;
                e.error = None;
            }
            Err(error) => {
                let msg = format!("Could not start OneTagger lookup. {error}");
                self.match_enrichment.status = msg.clone();
                self.toast_err(msg);
            }
        }
    }

    fn save_match_hit(&mut self, mut hit: PendingSave) {
        if !self.track(hit.key.id).is_some_and(|t| hit.key.matches(t)) {
            self.match_enrichment.stale += 1;
            return;
        }
        match hit
            .key
            .save_without_wait(&mut self.db, hit.provider, &hit.tags)
        {
            Ok(Some((saved, fresh))) => {
                self.match_enrichment
                    .evidence
                    .insert(hit.key.id, (hit.key, saved));
                self.match_enrichment.saved += usize::from(fresh);
                self.match_evidence_updated();
            }
            Ok(None) => self.match_enrichment.stale += 1,
            Err(error) => {
                let busy = error
                    .downcast_ref::<rusqlite::Error>()
                    .and_then(|e| e.sqlite_error_code())
                    .is_some_and(|e| {
                        matches!(
                            e,
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        )
                    });
                let now = Instant::now();
                if busy && now < hit.expires {
                    hit.retry_at = (now + SAVE_RETRY).min(hit.expires);
                    self.ctx.request_repaint_after(hit.retry_at - now);
                    self.match_enrichment.status =
                        "Waiting to save OneTagger results. Another library write is active."
                            .into();
                    self.match_enrichment.pending_save = Some(hit);
                } else {
                    self.match_enrichment.error = Some(if busy {
                        "The library stayed busy for 5 seconds. Retry the lookup after the other write finishes".into()
                    } else {
                        error.to_string()
                    });
                    self.cancel_match_enrichment();
                }
            }
        }
    }

    pub(crate) fn poll_match_enrichment(&mut self) {
        let Some(worker) = &self.match_enrichment.worker else {
            return;
        };
        if worker.discarded {
            if worker.thread.is_finished() {
                self.match_enrichment.worker.take();
                if !self.match_enrichment.status.is_empty() {
                    self.match_enrichment.status = "OneTagger lookup stopped.".into();
                }
            } else {
                self.ctx.request_repaint_after(SAVE_RETRY);
            }
            return;
        }
        if let Some(hit) = self.match_enrichment.pending_save.take() {
            let remaining = hit.retry_at.saturating_duration_since(Instant::now());
            if !remaining.is_zero() {
                self.match_enrichment.pending_save = Some(hit);
                self.ctx.request_repaint_after(remaining);
            } else {
                self.save_match_hit(hit);
                if self.match_enrichment.pending_save.is_none() {
                    self.ctx.request_repaint();
                }
            }
            return;
        }
        let cancelled = worker.cancel.load(Ordering::Acquire);
        let received = worker.next_event(cancelled);
        match received {
            Err(mpsc::TryRecvError::Empty) => return,
            Ok(Event::Started(provider, title)) if !cancelled => {
                let e = &mut self.match_enrichment;
                e.status = format!(
                    "OneTagger · {} of {} eligible tracks finished · Last request · {} · {title}",
                    e.checked,
                    e.total,
                    provider.name()
                );
            }
            Ok(Event::Hit(key, provider, tags)) if !cancelled => {
                self.save_match_hit(PendingSave::new(key, provider, tags));
                if self.match_enrichment.pending_save.is_some() {
                    return;
                }
            }
            Ok(Event::Checked(n)) if !cancelled => {
                let e = &mut self.match_enrichment;
                e.checked += n;
                e.status = format!(
                    "OneTagger · {} of {} eligible tracks finished · {} selected",
                    e.checked,
                    e.total,
                    e.selection.total()
                );
            }
            Ok(Event::Paused(provider, why)) if !cancelled => {
                self.match_enrichment.status =
                    format!("{} paused for this lookup · {why}", provider.name());
            }
            Ok(Event::End(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                let e = &mut self.match_enrichment;
                let report = received.ok().and_then(|ev| {
                    if let Event::End(r) = ev {
                        Some(r)
                    } else {
                        None
                    }
                });
                let outcome = if e.error.is_some() {
                    "Stopped"
                } else if cancelled {
                    "Cancelled"
                } else if report.is_none() {
                    "Worker stopped unexpectedly"
                } else if report
                    .as_ref()
                    .is_some_and(|r| r.stats.iter().any(|s| s.paused.is_some()))
                {
                    "Finished with provider pauses"
                } else {
                    "Complete"
                };
                let toast = format!("OneTagger · {outcome} · {} saved", e.saved);
                let reason = e.error.take().unwrap_or_else(|| outcome.to_owned());
                e.worker.take();
                e.status = format!(
                    "OneTagger · {reason}. Saved {}. {}.",
                    counted(e.saved, "source record", "source records"),
                    e.selection.summary()
                );
                if let Some(report) = report {
                    e.outcomes = report.tracks;
                    use std::fmt::Write;
                    let _ = write!(
                        e.status,
                        " Attempted {} of {}. {} blocked by provider pauses.",
                        report.attempted_tracks,
                        counted(e.total, "eligible track", "eligible tracks"),
                        report.blocked_tracks
                    );
                    if e.stale > 0 {
                        let _ = write!(
                            e.status,
                            " Discarded {} for changed or removed tracks.",
                            counted(e.stale, "result", "results")
                        );
                    }
                    for &provider in &e.sources {
                        let idx = provider_index(provider);
                        let stat = &report.stats[idx];
                        let _ = write!(
                            e.status,
                            " {} · {}, {}, {}",
                            provider.name(),
                            counted(stat.hits, "hit", "hits"),
                            counted(stat.misses, "miss", "misses"),
                            counted(e.cached[idx], "cached track", "cached tracks")
                        );
                        if stat.ambiguous > 0 {
                            let _ = write!(
                                e.status,
                                ", {}",
                                counted(stat.ambiguous, "ambiguous result", "ambiguous results")
                            );
                        }
                        if stat.no_tags > 0 {
                            let _ = write!(
                                e.status,
                                ", including {}",
                                counted(
                                    stat.no_tags,
                                    "identification without extra tags",
                                    "identifications without extra tags"
                                )
                            );
                        }
                        if let Some(reason) = &stat.paused {
                            let _ = write!(
                                e.status,
                                ", paused ({reason}), {} skipped",
                                counted(stat.skipped, "later query", "later queries")
                            );
                        }
                        e.status.push('.');
                    }
                }
                self.toast(toast);
                return;
            }
            _ => {}
        }
        // UI wakes on each worker message; drain any coalesced messages on the next frame.
        self.ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(path: &str, title: &str) -> Track {
        Track {
            path: path.into(),
            artist: "Artist".into(),
            title: title.into(),
            missing: true,
            genre: "Library genre".into(),
            label: "Library label".into(),
            ..Track::default()
        }
    }

    fn request(key: Identity, providers: &[Provider]) -> Request {
        let query = LookupQuery::new(
            &key.artist,
            &key.title,
            &key.mix_name,
            super::super::lookup_query::LookupOrigin::Catalog,
        )
        .unwrap();
        Request {
            key,
            query,
            missing: providers.to_vec(),
        }
    }

    fn provider_tags(provider: Provider) -> MatchTags {
        MatchTags {
            provider: provider.name().into(),
            genres: vec!["House".into()],
            ..MatchTags::default()
        }
    }

    #[test]
    fn approved_pair_can_save_exact_identity_without_any_enrichment_tags() -> Result<()> {
        use crate::app::lookup_query::{catalog_query, LookupOrigin};
        let folder = tempfile::tempdir()?;
        let mut db = Db::open(&folder.path().join("library.db"))?;
        let mut track = song("/dj/clip.mp3", "Bellaire - Paris City Jazz");
        track.artist.clear();
        track.id = db.insert_track(&track)?;
        let sources = [Provider::Itunes];
        let choice = LookupChoice::new(&track, catalog_query(&track).unwrap());
        assert!(matches!(
            selected_query(&track, &sources, None, None),
            Err(SkipLookup::Suggestion(_))
        ));
        let request = selected_query(&track, &sources, None, Some(&choice)).unwrap();
        let tags = MatchTags {
            provider: "iTunes".into(),
            track_id: "1753987284".into(),
            release_id: "1753987282".into(),
            matched_artist: "Bellaire".into(),
            matched_title: "Paris City Jazz".into(),
            genre_scope: "track".into(),
            ..Default::default()
        };
        assert!(
            request
                .key
                .save(&mut db, Provider::Itunes, &tags)?
                .unwrap()
                .1
        );
        let saved = load_evidence(&db.conn, Some(track.id))?;
        assert!(matches!(
            selected_query(&track, &sources, saved.get(&track.id), None),
            Err(SkipLookup::Cached)
        ));
        let missing = selected_query(&track, &Provider::ALL, saved.get(&track.id), None).unwrap();
        assert_eq!(missing.query.origin, LookupOrigin::Saved);
        assert_eq!(missing.query.artist, "Bellaire");
        assert_eq!(missing.query.title, "Paris City Jazz");
        assert!(!missing.missing.contains(&Provider::Itunes));
        let changed = MatchTags {
            provider: "Deezer".into(),
            matched_title: "Paris City Jazz (Live)".into(),
            ..tags
        };
        assert!(request
            .key
            .save(&mut db, Provider::Deezer, &changed)?
            .is_none());
        let stored = db.track(track.id).unwrap();
        assert_eq!(stored.artist, "");
        assert_eq!(stored.title, track.title);
        Ok(())
    }

    #[test]
    fn invalid_catalog_text_skips_only_its_own_track_including_a_long_mix_name() {
        let mut long_mix = song("/long", "Track");
        long_mix.mix_name = "東".repeat(170);
        let mut missing_title = song("/empty", " ");
        missing_title.mix_name = "Extended Mix".into();
        let rows = [
            song("/control", "bad\ntrack"),
            long_mix,
            missing_title,
            song("/valid", "Good mix"),
        ];
        let sources = [Provider::Itunes];
        let requests = rows
            .iter()
            .filter_map(|t| selected_query(t, &sources, None, None).ok())
            .collect();
        let looked_up = Mutex::new(Vec::new());
        run_batch(
            requests,
            &sources,
            &AtomicBool::new(false),
            |_| true,
            |_| Turn::Ready(()),
            |_, _, title| {
                looked_up.lock().unwrap().push(title.to_owned());
                Ok(LookupOutcome::NoMatch)
            },
        );
        assert_eq!(looked_up.into_inner().unwrap(), ["Good mix"]);
    }

    #[test]
    fn a_contended_save_yields_to_the_ui_and_rechecks_cancellation_and_catalog_reset() -> Result<()>
    {
        // App::open_library uses PREPDECK_DATA. Isolate it from parallel tests
        // and from the developer's real catalog without modifying process globals.
        const CHILD: &str = "RECORDBOX_LOOKUP_CONTENTION_FIXTURE";
        if std::env::var_os(CHILD).is_none() {
            let profile = tempfile::tempdir()?;
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "a_contended_save_yields_to_the_ui_and_rechecks_cancellation_and_catalog_reset",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("PREPDECK_DATA", profile.path())
                .output()?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            anyhow::ensure!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        }
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        let mut t = song("/offline/contended", "Track");
        t.id = app.db.insert_track(&t)?;
        app.reload_tracks();
        let key = Identity::new(&t);
        let other = rusqlite::Connection::open(app.db.active_library_path())?;
        let test_worker = || {
            let (tx, rx) = mpsc::channel();
            let worker = Worker {
                rx,
                cancel: Arc::new(AtomicBool::new(false)),
                thread: thread::spawn(|| ()),
                discarded: false,
            };
            (tx, worker)
        };
        let (tx, worker) = test_worker();
        app.match_enrichment.worker = Some(worker);
        app.match_enrichment.sources = Provider::ALL.to_vec();
        app.db.conn.busy_timeout(Duration::from_millis(4321))?;
        let send_hit = |p| {
            tx.send(Event::Hit(key.clone(), p, provider_tags(p)))
                .unwrap()
        };
        other.execute_batch("BEGIN IMMEDIATE")?;
        send_hit(Provider::MusicBrainz);
        let start = Instant::now();
        app.poll_match_enrichment();
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "the frame waited on the writer lock"
        );
        assert!(app.match_tags(t.id).is_empty());
        assert_eq!(
            app.db
                .conn
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, u32>(0))?,
            4321
        );
        other.execute_batch("ROLLBACK")?;
        app.match_enrichment.pending_save.as_mut().unwrap().retry_at = Instant::now();
        app.poll_match_enrichment();
        assert!(has_provider(app.match_tags(t.id), Provider::MusicBrainz));

        other.execute_batch("BEGIN IMMEDIATE")?;
        send_hit(Provider::Itunes);
        app.poll_match_enrichment();
        assert!(app.match_enrichment.pending_save.is_some());
        // Simulate reaching the deadline without sleeping on the test runner.
        let pending = app.match_enrichment.pending_save.as_mut().unwrap();
        pending.retry_at = Instant::now();
        pending.expires = pending.retry_at;
        app.poll_match_enrichment();
        assert!(app
            .match_enrichment
            .error
            .as_deref()
            .unwrap()
            .contains("library stayed busy"));
        assert!(app.match_enrichment.pending_save.is_none());
        assert!(app
            .match_enrichment
            .worker
            .as_ref()
            .unwrap()
            .cancel
            .load(Ordering::Acquire));
        other.execute_batch("ROLLBACK")?;
        for _ in 0..MATCH_LOOKUP_LIMIT {
            send_hit(Provider::Deezer);
        }
        let mut stats: Vec<_> = Provider::ALL
            .iter()
            .map(|_| ProviderStats::default())
            .collect();
        stats[provider_index(Provider::Deezer)].ambiguous = 2;
        stats[provider_index(Provider::Deezer)].hits = 1;
        stats[provider_index(Provider::Deezer)].no_tags = 1;
        tx.send(Event::End(Report {
            tracks: TrackReports::default(),
            stats,
            attempted_tracks: 1,
            blocked_tracks: 0,
        }))
        .unwrap();
        app.poll_match_enrichment();
        assert!(
            !app.match_enrichment_running(),
            "canceled replies held the report behind one UI frame per hit"
        );
        assert!(app
            .match_enrichment_status()
            .contains("library stayed busy"));
        assert!(app.match_enrichment_status().contains("Deezer · 1 hit, 0 misses, 0 cached tracks, 2 ambiguous results, including 1 identification without extra tags."));
        assert!(app
            .match_enrichment_status()
            .contains("Saved 1 source record."));
        assert_eq!(
            app.toasts.last().unwrap().text,
            "OneTagger · Stopped · 1 saved"
        );

        let (old_catalog, worker) = test_worker();
        app.match_enrichment.worker = Some(worker);
        old_catalog
            .send(Event::Hit(
                key,
                Provider::Deezer,
                provider_tags(Provider::Deezer),
            ))
            .unwrap();
        app.reset_match_enrichment();
        app.poll_match_enrichment();
        assert!(app.match_enrichment_status().is_empty());
        assert_eq!(load_evidence(&app.db.conn, Some(t.id))?[&t.id].1.len(), 1);
        Ok(())
    }

    #[test]
    fn offline_track_is_eligible_and_saved_evidence_respects_edits_and_deletion() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("library.db");
        let mut db = Db::open(&path)?;
        let mut t = song("/detached/disc.flac", "Title");
        t.id = db.insert_track(&t)?;
        let key = selected_query(&t, &Provider::ALL, None, None)
            .expect("catalog text is enough")
            .key;
        for p in Provider::ALL {
            assert!(key.save(&mut db, p, &provider_tags(p))?.unwrap().1);
        }
        drop(db);
        let mut db = Db::open(&path)?;
        let evidence = load_evidence(&db.conn, None)?;
        assert!(selected_query(&t, &Provider::ALL, evidence.get(&t.id), None).is_err());
        assert_eq!(evidence[&t.id].1.len(), Provider::ALL.len());
        let local = db.track(t.id).unwrap();
        assert_eq!(
            (local.genre.as_str(), local.label.as_str()),
            ("Library genre", "Library label")
        );
        for column in ["artist", "title", "mix_name", "path"] {
            let previous: String = db.conn.query_row(
                &format!("SELECT {column} FROM tracks WHERE id=?1"),
                [t.id],
                |r| r.get(0),
            )?;
            db.conn.execute(
                &format!("UPDATE tracks SET {column}='changed' WHERE id=?1"),
                [t.id],
            )?;
            assert!(key
                .save(&mut db, Provider::Deezer, &provider_tags(Provider::Deezer))?
                .is_none());
            assert!(load_evidence(&db.conn, None)?.is_empty());
            let q = selected_query(
                &db.track(t.id).unwrap(),
                &Provider::ALL,
                evidence.get(&t.id),
                None,
            )
            .unwrap();
            assert_eq!(q.missing, Provider::ALL);
            db.conn.execute(
                &format!("UPDATE tracks SET {column}=?1 WHERE id=?2"),
                rusqlite::params![previous, t.id],
            )?;
        }
        db.delete_track(t.id)?;
        assert!(key
            .save(
                &mut db,
                Provider::MusicBrainz,
                &provider_tags(Provider::MusicBrainz)
            )?
            .is_none());
        for table in ["match_enrichment", "match_enrichment_sources"] {
            assert_eq!(
                db.conn
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                        .get::<_, i64>(0))?,
                0
            );
        }
        Ok(())
    }

    #[test]
    fn concurrent_writers_add_missing_sources_without_replacing_the_legacy_evidence() -> Result<()>
    {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("library.db");
        let mut db = Db::open(&path)?;
        let mut t = song("/old.flac", "Original");
        t.id = db.insert_track(&t)?;
        let key = Identity::new(&t);
        // A literal v0.9.1 payload has neither the release fields nor a provider-scoped key.
        let legacy = r#"{"provider":"MusicBrainz","genres":["house"],"recording_id":"old-recording","label":"Existing label"}"#;
        db.conn.execute("INSERT INTO match_enrichment(track_id,path,artist,title,mix_name,evidence) VALUES (?1,?2,?3,?4,?5,?6)",
            rusqlite::params![key.id, key.path, key.artist, key.title, key.mix_name, legacy])?;
        let current = load_evidence(&db.conn, None)?;
        assert_eq!(
            selected_query(&t, &Provider::ALL, current.get(&t.id), None)
                .unwrap()
                .missing,
            Provider::ALL[1..]
        );

        let mut a = Db::open(&path)?;
        let mut b = Db::open(&path)?;
        let barrier = std::sync::Barrier::new(2);
        let write = |db: &mut Db, provider| {
            barrier.wait();
            key.save(db, provider, &provider_tags(provider))
        };
        thread::scope(|s| -> Result<()> {
            let one = s.spawn(|| write(&mut a, Provider::Itunes));
            let two = s.spawn(|| write(&mut b, Provider::Deezer));
            let (first, second) = (one.join().unwrap()?.unwrap(), two.join().unwrap()?.unwrap());
            assert!(first.1 && second.1);
            let mut lengths = [first.0.len(), second.0.len()];
            lengths.sort();
            assert_eq!(lengths, [2, 3]);
            Ok(())
        })?;
        let (all, inserted) = key
            .save(
                &mut db,
                Provider::MusicBrainz,
                &provider_tags(Provider::MusicBrainz),
            )?
            .unwrap();
        assert!(!inserted);
        assert_eq!(all.len(), 3);
        assert_eq!(
            all.iter()
                .find(|e| e.provider == "MusicBrainz")
                .unwrap()
                .recording_id,
            "old-recording"
        );
        assert_eq!(
            db.conn.query_row(
                "SELECT evidence FROM match_enrichment WHERE track_id=?1",
                [key.id],
                |r| r.get::<_, String>(0)
            )?,
            legacy
        );
        Ok(())
    }

    #[test]
    fn separate_mix_title_is_sent_once_and_different_editions_stay_distinct() {
        let mut t = song("/track.flac", "Track");
        t.mix_name = "Extended Mix".into();
        assert_eq!(edition_title(&t.title, &t.mix_name), "Track (Extended Mix)");
        for title in [
            "Track (extended mix)",
            "Track [Extended Mix]",
            "Track – Extended Mix",
        ] {
            t.title = title.into();
            assert_eq!(edition_title(&t.title, &t.mix_name), title);
        }
        t.title = "Track".into();
        let extended = Identity::new(&t);
        t.mix_name = "Radio Edit".into();
        assert!(!extended.matches(&t));
        let calls = Mutex::new(Vec::new());
        let sources = [Provider::MusicBrainz];
        run_batch(
            vec![
                request(extended, &sources),
                request(Identity::new(&t), &sources),
            ],
            &sources,
            &AtomicBool::new(false),
            |_| true,
            |_| Turn::Ready(()),
            |_, _, title| {
                calls.lock().unwrap().push(title.to_owned());
                Ok(LookupOutcome::NoMatch)
            },
        );
        assert_eq!(
            calls.into_inner().unwrap(),
            ["Track (Extended Mix)", "Track (Radio Edit)"]
        );
    }

    #[test]
    fn duplicate_queries_share_provider_calls_and_paused_services_leave_other_sources_running() {
        use Provider::*;
        let sources = [MusicBrainz, Itunes, Deezer];
        let songs = [
            ("one", "same"),
            ("two", "next"),
            ("three", "same"),
            ("four", "later"),
        ];
        let requests = songs
            .into_iter()
            .enumerate()
            .map(|(i, (path, title))| {
                let mut t = song(path, title);
                t.id = i as i64;
                // This row already has iTunes. The matching second copy needs it.
                request(
                    Identity::new(&t),
                    if i == 0 {
                        &[MusicBrainz, Deezer]
                    } else {
                        &sources
                    },
                )
            })
            .collect();
        let calls = Mutex::new(Vec::new());
        let mut hits = vec![];
        let mut report = vec![];
        let mut checked = 0;
        run_batch(
            requests,
            &sources,
            &AtomicBool::new(false),
            |event| {
                match event {
                    Event::Hit(key, p, _) => hits.push((key.id, p)),
                    Event::Checked(n) => checked += n,
                    Event::End(r) => {
                        assert_eq!((r.attempted_tracks, r.blocked_tracks), (4, 0));
                        report = r.stats;
                    }
                    _ => (),
                }
                true
            },
            |_| Turn::Ready(()),
            |p, _, title| {
                calls.lock().unwrap().push((p, title.to_owned()));
                match (p, title) {
                    (MusicBrainz, _) => Err(ProviderError::RateLimited.into()),
                    (Deezer, _) => Err(ProviderError::Unsupported.into()),
                    (_, "next") => Ok(LookupOutcome::NoMatch),
                    _ => Ok(LookupOutcome::Matched(Box::new(provider_tags(p)))),
                }
            },
        );
        let mut calls = calls.into_inner().unwrap();
        calls.sort_by_key(|(provider, _)| provider_index(*provider));
        assert_eq!(
            calls
                .iter()
                .map(|(p, t)| (*p, t.as_str()))
                .collect::<Vec<_>>(),
            [
                (MusicBrainz, "same"),
                (Itunes, "same"),
                (Itunes, "next"),
                (Itunes, "later"),
                (Deezer, "same")
            ]
        );
        assert_eq!(hits, [(2, Itunes), (3, Itunes)]);
        assert_eq!(checked, 4);
        assert_eq!(report[provider_index(MusicBrainz)].skipped, 2);
        assert_eq!(report[provider_index(Deezer)].skipped, 2);
        assert_eq!(
            (
                report[provider_index(Itunes)].hits,
                report[provider_index(Itunes)].misses
            ),
            (2, 1)
        );
    }

    #[test]
    fn duplicate_queries_save_identified_tracks_even_when_a_provider_has_no_genre() {
        let sources = [Provider::ItunesGb];
        let requests = [
            "hit",
            "ambiguous",
            "ambiguous",
            "untagged",
            "missing",
            "hit",
        ]
        .into_iter()
        .enumerate()
        .map(|(id, title)| {
            let mut track = song(&format!("/{id}"), title);
            track.id = id as i64;
            request(Identity::new(&track), &sources)
        })
        .collect();
        let mut saved = Vec::new();
        let mut counts = None;
        run_batch(
            requests,
            &sources,
            &AtomicBool::new(false),
            |event| {
                match event {
                    Event::Hit(key, _, _) => saved.push(key.id),
                    Event::End(report) => {
                        let stat = &report.stats[provider_index(Provider::ItunesGb)];
                        counts = Some((
                            stat.hits,
                            stat.ambiguous,
                            stat.no_tags,
                            stat.misses,
                            report.attempted_tracks,
                        ));
                        assert_eq!(
                            report.tracks.0[&2].2,
                            [(
                                Provider::ItunesGb,
                                "Multiple possible recordings or editions"
                            )]
                        );
                        assert_eq!(
                            report.tracks.0[&3].2,
                            [(Provider::ItunesGb, "Exact recording identified")]
                        );
                        assert_eq!(
                            report.tracks.0[&4].2,
                            [(Provider::ItunesGb, "No exact recording found")]
                        );
                    }
                    _ => {}
                }
                true
            },
            |_| Turn::Ready(()),
            |p, _, title| {
                Ok(match title {
                    "hit" => LookupOutcome::Matched(Box::new(provider_tags(p))),
                    "ambiguous" => LookupOutcome::Ambiguous,
                    "untagged" => LookupOutcome::Matched(Box::new(MatchTags {
                        provider: p.name().into(),
                        ..Default::default()
                    })),
                    "missing" => LookupOutcome::NoMatch,
                    _ => unreachable!(),
                })
            },
        );
        assert_eq!(counts, Some((2, 1, 1, 1, 6)));
        assert_eq!(saved, [0, 5, 3]);
    }

    #[test]
    fn credential_failures_pause_only_the_affected_catalogs_in_this_lookup() {
        use Provider::*;
        let sources = [Spotify, Beatport, Jamendo];
        let requests = ["First", "Second"]
            .into_iter()
            .enumerate()
            .map(|(id, title)| {
                let mut track = song(title, title);
                track.id = id as i64;
                request(Identity::new(&track), &sources)
            })
            .collect();
        let calls = Mutex::new(Vec::new());
        let mut report = None;
        run_batch(
            requests,
            &sources,
            &AtomicBool::new(false),
            |event| {
                if let Event::End(summary) = event {
                    report = Some(summary);
                }
                true
            },
            |_| Turn::Ready(()),
            |provider, _, _| {
                calls.lock().unwrap().push(provider);
                match provider {
                    Spotify => Err(ProviderError::AccountQuota.into()),
                    Beatport => Err(ProviderError::AccessDenied.into()),
                    Jamendo => Ok(LookupOutcome::NoMatch),
                    _ => unreachable!(),
                }
            },
        );
        let report = report.unwrap();
        let mut calls = calls.into_inner().unwrap();
        calls.sort_by_key(|p| provider_index(*p));
        assert_eq!(calls, [Beatport, Jamendo, Jamendo, Spotify]);
        assert_eq!((report.attempted_tracks, report.blocked_tracks), (2, 0));
        assert_eq!(report.stats[provider_index(Jamendo)].misses, 2);
        assert!(report.stats[provider_index(Spotify)]
            .paused
            .as_deref()
            .unwrap()
            .contains("application quota"));
        assert!(report.stats[provider_index(Beatport)]
            .paused
            .as_deref()
            .unwrap()
            .contains("access denied"));
    }

    #[test]
    fn storefronts_share_apples_cooldown_and_other_catalogs_continue() {
        use Provider::*;
        let sources = [ItunesGb, Itunes, Discogs];
        let requests = vec![request(Identity::new(&song("one", "Title")), &sources)];
        let calls = Mutex::new(Vec::new());
        run_batch(
            requests,
            &sources,
            &AtomicBool::new(false),
            |_| true,
            |_| Turn::Ready(()),
            |p, _, _| {
                calls.lock().unwrap().push(p);
                if p == ItunesGb {
                    Err(ProviderError::RateLimited.into())
                } else {
                    Ok(LookupOutcome::NoMatch)
                }
            },
        );
        let mut calls = calls.into_inner().unwrap();
        calls.sort_by_key(|p| provider_index(*p));
        assert_eq!(calls, [ItunesGb, Discogs]);
        assert_eq!(ItunesGb.request_budget(), Itunes.request_budget());
    }

    #[test]
    fn cancellation_after_lookup_discards_the_reply_and_stops_before_the_next_source() {
        let cancel = AtomicBool::new(false);
        let sources = [Provider::Itunes, Provider::ItunesGb];
        let attempted = Mutex::new(Vec::new());
        let mut hits = 0;
        let mut ended = false;
        run_batch(
            vec![request(Identity::new(&song("one", "song")), &sources)],
            &sources,
            &cancel,
            |e| {
                match e {
                    Event::Hit(..) => hits += 1,
                    Event::End(_) => ended = true,
                    _ => (),
                };
                true
            },
            |_| Turn::Ready(()),
            |p, _, _| {
                attempted.lock().unwrap().push(p);
                cancel.store(true, Ordering::Release);
                Ok(LookupOutcome::Matched(Box::new(provider_tags(p))))
            },
        );
        assert_eq!(attempted.into_inner().unwrap(), [Provider::Itunes]);
        assert!(ended && hits == 0);
    }

    #[test]
    fn a_cooling_provider_yields_to_an_available_source_for_the_same_track() {
        let sources = [Provider::MusicBrainz, Provider::Itunes];
        let ready = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(2);
        let calls = Mutex::new(Vec::new());
        run_batch(
            vec![request(Identity::new(&song("/x", "song")), &sources)],
            &sources,
            &AtomicBool::new(false),
            |_| true,
            |p| {
                if p == Provider::MusicBrainz
                    && !ready.load(Ordering::Acquire)
                    && Instant::now() < deadline
                {
                    Turn::Wait(Duration::from_millis(10))
                } else {
                    Turn::Ready(())
                }
            },
            |p, _, _| {
                calls.lock().unwrap().push(p);
                if p == Provider::Itunes {
                    ready.store(true, Ordering::Release);
                }
                Ok(LookupOutcome::NoMatch)
            },
        );
        assert_eq!(
            calls.into_inner().unwrap(),
            [Provider::Itunes, Provider::MusicBrainz]
        );
    }

    #[test]
    fn an_independent_catalog_can_reach_later_tracks_while_apple_preserves_storefront_order() {
        use Provider::*;
        let sources = [MusicBrainz, ItunesGb, Deezer, Itunes];
        let requests = ["first", "second"]
            .into_iter()
            .enumerate()
            .map(|(id, title)| {
                let mut t = song(title, title);
                t.id = id as i64;
                request(Identity::new(&t), &sources)
            })
            .collect();
        let (release, musicbrainz) = mpsc::channel();
        let musicbrainz = Mutex::new(musicbrainz);
        let overlapped = AtomicBool::new(false);
        let apple = Mutex::new(Vec::new());
        let mut looked_up = 0;
        let mut checked = 0;
        run_batch(
            requests,
            &sources,
            &AtomicBool::new(false),
            |event| {
                match event {
                    Event::Checked(n) => {
                        assert!(overlapped.load(Ordering::Acquire));
                        checked += n;
                    }
                    Event::End(report) => {
                        looked_up = report.attempted_tracks;
                        for outcomes in report.tracks.0.values().map(|(_, _, outcomes)| outcomes) {
                            assert_eq!(
                                outcomes.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
                                sources
                            );
                        }
                    }
                    _ => {}
                }
                true
            },
            |_| Turn::Ready(()),
            |provider, _, title| {
                match (provider, title) {
                    (MusicBrainz, "first") => {
                        overlapped.store(
                            musicbrainz
                                .lock()
                                .unwrap()
                                .recv_timeout(Duration::from_secs(3))
                                .is_ok(),
                            Ordering::Release,
                        );
                    }
                    (Deezer, "second") => release.send(()).unwrap(),
                    (Itunes | ItunesGb, _) => {
                        apple.lock().unwrap().push((provider, title.to_owned()))
                    }
                    _ => {}
                }
                Ok(LookupOutcome::NoMatch)
            },
        );
        assert!(overlapped.load(Ordering::Acquire));
        assert_eq!((looked_up, checked), (2, 2));
        let apple = apple.into_inner().unwrap();
        assert_eq!(
            apple
                .iter()
                .map(|(p, title)| (*p, title.as_str()))
                .collect::<Vec<_>>(),
            [
                (ItunesGb, "first"),
                (Itunes, "first"),
                (ItunesGb, "second"),
                (Itunes, "second")
            ]
        );
    }

    #[test]
    fn a_paused_only_provider_does_not_claim_remaining_tracks_were_attempted() {
        let sources = [Provider::MusicBrainz];
        let requests = [("first", 1), ("second", 2)].map(|(title, id)| {
            let mut t = song(title, title);
            t.id = id;
            request(Identity::new(&t), &sources)
        });
        let mut counts = None;
        run_batch(
            requests.into(),
            &sources,
            &AtomicBool::new(false),
            |e| {
                if let Event::End(r) = e {
                    counts = Some((r.attempted_tracks, r.blocked_tracks));
                }
                true
            },
            |_| Turn::Ready(()),
            |_, _, _| Err(ProviderError::RateLimited.into()),
        );
        assert_eq!(counts, Some((1, 1)));
    }

    #[test]
    fn rate_limit_carries_across_batches_and_distinct_provider_slots_are_independent() {
        let last = Mutex::new(None);
        let other = Mutex::new(None);
        let gap = Duration::from_millis(12);
        let Turn::Ready(first) = provider_turn(&last, gap) else {
            panic!("free slot")
        };
        assert!(matches!(provider_turn(&last, gap), Turn::Wait(_)));
        assert!(matches!(provider_turn(&other, gap), Turn::Ready(_)));
        drop(first);
        let finished = last.lock().unwrap().unwrap();
        while let Turn::Wait(d) = provider_turn(&last, gap) {
            thread::sleep(d);
        }
        assert!(finished.elapsed() >= gap);
    }
}
