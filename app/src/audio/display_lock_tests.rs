//! #60: what the interface paints of a deck every frame (play state, STEMS parts, SLIP hold)
//! comes from what the output callback published, so painting takes no deck lock the callback
//! could find held. A held lock costs the callback a spin from the shared budget, and a lock
//! that stays held (the interface thread preempted while holding it) a gap in that deck.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
const FRAMES: usize = 128;

/// Whether this is the child process that runs the named test, alone, so that the engine's
/// lock counters count only this test (the parent only checks that it passed).
fn in_child(test: &str) -> bool {
    const CHILD: &str = "RECORDBOX_DISPLAY_LOCK_TEST";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
    eprint!(
        "{}",
        stderr
            .lines()
            .filter(|l| l.starts_with("display:"))
            .map(|l| format!("{l}\n"))
            .collect::<String>()
    );
    false
}

fn tone(seconds: f64, sr: u32) -> Arc<Decoded> {
    let frames = (seconds * f64::from(sr)) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let v = (0.2 * (std::f64::consts::TAU * 330.0 * i as f64 / f64::from(sr)).sin()) as f32;
        samples.push(v);
        samples.push(v);
    }
    Arc::new(Decoded {
        sr,
        samples,
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    })
}

/// What each deck holds, and so what painting it must show.
fn expected(n: usize) -> DeckDisplay {
    DeckDisplay {
        playing: n != 3,
        stem_on: [n % 2 == 0, true, n == 1, n != 2],
        stems_ready: n == 2,
        slip_enabled: n == 1,
        slip_hold: n == 1,
    }
}

/// Four loaded decks, three playing; deck 3 with STEMS and deck 2 holding a pad with SLIP on.
fn loaded_player() -> Player {
    let mut player = Player::with_device(None, false);
    player.renders_for_test = true;
    let sr = 44_100;
    let audio = tone(12.0, sr);
    for (n, deck) in player.decks.iter().enumerate() {
        let want = expected(n);
        let mut s = deck.lock();
        s.audio = Some(audio.clone());
        s.playing = want.playing;
        s.volume = 0.8;
        s.gain = 1.0;
        s.trim = 1.0;
        s.ch_fader = 1.0;
        s.fader = 1.0;
        s.tempo = 1.0;
        s.cfx_color = 0.5;
        s.stem_on = want.stem_on;
        s.slip = want.slip_enabled;
        s.slip_hold = want.slip_hold;
        if want.stems_ready {
            let len = audio.frames();
            s.stems = Some(Arc::new(crate::stems::Stems {
                len,
                data: vec![0.05; len * 8],
            }));
        }
    }
    player
}

/// Hold `deck` from another thread for `hold`, starting before this returns.
fn hold_deck(deck: Arc<Mutex<PlayState>>, hold: Duration) -> std::thread::JoinHandle<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _guard = deck.lock();
        tx.send(()).unwrap();
        std::thread::sleep(hold);
    });
    rx.recv().unwrap();
    holder
}

#[test]
fn waveform_paint_uses_the_same_decks_last_position_while_its_lock_is_busy() {
    let player = Player::with_device(None, false);
    let audio = tone(1.0, RATE);
    for (deck, seconds) in [(0, 0.25), (1, 0.5)] {
        let mut state = player.decks[deck].lock();
        state.audio = Some(audio.clone());
        state.pos = seconds * f64::from(RATE);
    }
    assert_eq!(player.waveform_position(0), (0.25, false));
    assert_eq!(player.waveform_position(1), (0.5, false));

    let deck = player.decks[0].clone();
    let (locked, ready) = std::sync::mpsc::channel();
    let (unlock, release) = std::sync::mpsc::channel::<()>();
    let hold = std::thread::spawn(move || {
        let mut state = deck.lock();
        state.pos = f64::from(RATE) * 0.75;
        locked.send(()).unwrap();
        // Bound the old blocking path as well so it fails the assertion instead of hanging.
        let _ = release.recv_timeout(Duration::from_secs(2));
    });
    ready.recv_timeout(Duration::from_secs(2)).unwrap();
    let painted = player.waveform_position(0);
    drop(unlock);
    hold.join().unwrap();

    assert_eq!(painted, (0.25, false));
    assert_eq!(player.waveform_position(0), (0.75, false));
    assert_eq!(player.waveform_position(1), (0.5, false));
}

#[test]
fn painting_playing_decks_takes_no_lock_the_callback_finds_held() {
    const TEST: &str =
        "audio::display_lock_tests::painting_playing_decks_takes_no_lock_the_callback_finds_held";
    if !in_child(TEST) {
        return;
    }
    let player = loaded_player();
    let decks = player.decks.clone();
    let timing = Arc::clone(&player.buffer_load);
    let stop = Arc::new(AtomicBool::new(false));
    let rendered = Arc::new(std::sync::atomic::AtomicU64::new(0));
    // The output callback: 128-frame periods, about as often as a real 128-frame stream.
    let callback = {
        let stop = Arc::clone(&stop);
        let rendered = Arc::clone(&rendered);
        std::thread::spawn(move || {
            let mut out = vec![0.0f32; FRAMES * 2];
            let mut cue = vec![0.0f32; FRAMES * 2];
            let mut recovery = StreamDecks::new();
            let mut gain = MasterGain::for_stream();
            let mut periods = 0u64;
            while !stop.load(Relaxed) {
                render_cue(
                    &decks,
                    &mut out,
                    &mut cue,
                    2,
                    RATE,
                    &mut recovery,
                    Some(&timing.decks),
                    &mut gain,
                    None,
                );
                periods += 1;
                rendered.store(periods, Relaxed);
                std::thread::sleep(Duration::from_micros(1500));
            }
            periods
        })
    };
    let started = Instant::now();
    while (0..4).any(|n| DECK_FEEDBACK[n].read(Duration::from_millis(100)).is_none()) {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the callback never published"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // The interface paints the four decks frame after frame (here as fast as it can). A
    // window in which the callback thread was not scheduled for 100 ms (a busy test machine)
    // lets painting fall back to a lock attempt: such a window is measured again.
    let mut windows = Vec::new();
    let mut shown = [DeckDisplay::default(); 4];
    for _ in 0..5 {
        let contended = AUDIO_CONTENDED.load(Relaxed);
        let timeouts = DECK_LOCK_TIMEOUTS.load(Relaxed);
        DISPLAY_DECK_LOCKS.with(|n| n.set(0));
        let mut reads = 0u64;
        // At least 300 ms and 50 callbacks (sleeps are coarse on some systems).
        let until = Instant::now() + Duration::from_millis(300);
        let enough = rendered.load(Relaxed) + 50;
        while Instant::now() < until || rendered.load(Relaxed) < enough {
            for (n, shown) in shown.iter_mut().enumerate() {
                *shown = player.deck_display(n);
                reads += 1;
            }
        }
        let locks = DISPLAY_DECK_LOCKS.with(|n| n.get());
        let missed = AUDIO_CONTENDED.load(Relaxed) - contended;
        let timed_out = DECK_LOCK_TIMEOUTS.load(Relaxed) - timeouts;
        eprintln!(
            "display: {reads} deck reads took {locks} deck locks; the callback found a deck \
             held {missed} times ({timed_out} timed out)"
        );
        windows.push((locks, missed));
        if locks == 0 {
            break;
        }
    }
    stop.store(true, Relaxed);
    let periods = callback.join().unwrap();
    eprintln!("display: {periods} callbacks");
    for (n, shown) in shown.iter().enumerate() {
        assert_eq!(*shown, expected(n), "deck {}", n + 1);
    }
    assert!(periods >= 50, "only {periods} callbacks ran");
    assert!(
        windows.iter().any(|&(locks, missed)| locks == 0 && missed == 0),
        "painting took deck locks the callback needed (deck locks, callback misses) per window: {windows:?}"
    );

    // A deck held elsewhere (a controller worker, a stalled thread) never makes painting wait,
    // and what was last published still shows.
    let holders: Vec<_> = player
        .decks
        .iter()
        .map(|deck| hold_deck(Arc::clone(deck), Duration::from_millis(300)))
        .collect();
    let started = Instant::now();
    let shown: Vec<DeckDisplay> = (0..4).map(|n| player.deck_display(n)).collect();
    let waited = started.elapsed();
    for holder in holders {
        holder.join().unwrap();
    }
    eprintln!("display: four held decks read in {waited:?}");
    assert!(
        waited < Duration::from_millis(100),
        "painting waited {waited:?} for held decks"
    );
    for (n, shown) in shown.iter().enumerate() {
        assert_eq!(*shown, expected(n), "deck {} while held", n + 1);
    }
}

#[test]
fn what_a_deck_last_showed_is_kept_whole() {
    // The fallback when a deck is busy and nothing recent was published.
    for bits in 0..=u8::MAX {
        assert_eq!(DeckDisplay::from_bits(bits).bits(), bits);
    }
    for n in 0..4 {
        assert_eq!(DeckDisplay::from_bits(expected(n).bits()), expected(n));
    }
}
