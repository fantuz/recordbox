//! Once a deck plays, the output callback must not touch memory pages for the first time: a
//! first touch is a page fault, which the kernel serves on the audio thread (#110). Decoded
//! audio is written while it is decoded, and the render scratch is sized and written in the
//! first callbacks, so a steady render must fault on no page. Linux counts faults per thread.

use super::*;
use crate::rt_guard::{forbid_alloc, page_faults};

const RATE: u32 = 48_000;
const FRAMES: usize = 256;

fn tone(seconds: f64, sr: u32) -> Arc<Decoded> {
    let frames = (seconds * f64::from(sr)) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f64 / f64::from(sr);
        let v = (0.3 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()) as f32;
        samples.push(v);
        samples.push(0.8 * v);
    }
    Arc::new(Decoded {
        sr,
        samples,
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    })
}

fn decks() -> Vec<Arc<Mutex<PlayState>>> {
    let deck = |n: u8, sr: u32| PlayState {
        audio: Some(tone(40.0, sr)),
        playing: true,
        volume: 0.8,
        gain: 1.0,
        trim: 1.0,
        ch_fader: 1.0,
        fader: 1.0,
        smooth: true,
        deck_no: n,
        tempo: 1.0,
        cfx_color: 0.5,
        ..Default::default()
    };
    let mut decks = vec![
        deck(0, 44_100),
        deck(1, 44_100),
        deck(2, RATE),
        deck(3, 44_100),
    ];
    decks[0].tempo = 1.04;
    decks[1].master_tempo = true;
    decks[1].tempo = 0.97;
    decks[2].loop_range = Some((1.0, 1.5));
    decks[3].eq_on = true;
    decks[3].eq_gain = [0.0, 1.0, 1.2];
    decks.into_iter().map(|s| Arc::new(Mutex::new(s))).collect()
}

/// The per-stream state `render_cue` keeps between callbacks.
fn stream_state() -> StreamDecks {
    StreamDecks::new()
}

#[test]
fn steady_playback_faults_on_no_new_page() {
    let decks = decks();
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut cue = vec![0.0f32; FRAMES * 2];
    let mut recovery = stream_state();
    // A live stream's master section, with the limiter's look-ahead (#120).
    let mut gain = MasterGain::for_stream();
    // The first callbacks size the scratch and keylock buffers, as after a stream opens.
    for _ in 0..64 {
        render_cue(
            &decks,
            &mut out,
            &mut cue,
            2,
            RATE,
            &mut recovery,
            None,
            &mut gain,
            None,
        );
    }
    // Four passes of about 2.7 s each, each reading new parts of every track (about 230 pages
    // per deck). A path that needed new pages would fault hundreds of times in every pass. The
    // kernel can still fault a page that is resident, now and then (NUMA balancing samples
    // pages; khugepaged collapses them), so one pass may show a few faults, and no more.
    let mut passes = Vec::new();
    for _ in 0..4 {
        let before = page_faults();
        let ((), heap) = forbid_alloc(|| {
            for _ in 0..500 {
                render_cue(
                    &decks,
                    &mut out,
                    &mut cue,
                    2,
                    RATE,
                    &mut recovery,
                    None,
                    &mut gain,
                    None,
                );
            }
        });
        assert_eq!(heap, 0);
        passes.push(page_faults() - before);
    }
    assert!(out.iter().any(|v| v.abs() > 1e-4), "the decks are audible");
    let faulting = passes.iter().filter(|&&faults| faults > 0).count();
    assert!(
        faulting <= 1 && passes.iter().all(|&faults| faults <= 8),
        "page faults per pass of steady playback: {passes:?}"
    );
}

#[test]
fn the_check_sees_a_deck_whose_audio_was_never_touched() {
    // Control: a track whose pages are mapped but never written faults when it plays, so the
    // zero above is a measurement, not a counter that never moves.
    let frames = 20 * RATE as usize;
    // Audio the OS has dropped from memory: a large zeroed buffer whose pages are discarded,
    // so the next read of each page faults. (The allocator may hand back memory an earlier
    // test touched.) Small pages are requested first: with transparent huge pages a read
    // could map a whole 2 MiB zero page at once.
    let samples = vec![0.0f32; frames * 2];
    let start = (samples.as_ptr() as usize).next_multiple_of(4096);
    let end = (samples.as_ptr() as usize + samples.len() * 4) & !4095;
    // SAFETY: the page-aligned range lies inside the vector's own private anonymous memory.
    // MADV_DONTNEED makes its pages read back as zeros, which is what the vector holds.
    unsafe {
        libc::madvise(
            start as *mut libc::c_void,
            end - start,
            libc::MADV_NOHUGEPAGE,
        );
        libc::madvise(start as *mut libc::c_void, end - start, libc::MADV_DONTNEED);
    }
    let fresh = Arc::new(Decoded {
        sr: RATE,
        samples,
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    });
    let decks = decks();
    decks[2].lock().audio = Some(fresh);
    decks[2].lock().loop_range = None;
    decks[2].lock().pos = 0.0;
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut cue = vec![0.0f32; FRAMES * 2];
    let mut recovery = stream_state();
    let mut gain = MasterGain::default();
    for _ in 0..64 {
        render_cue(
            &decks,
            &mut out,
            &mut cue,
            2,
            RATE,
            &mut recovery,
            None,
            &mut gain,
            None,
        );
    }
    let before = page_faults();
    for _ in 0..500 {
        render_cue(
            &decks,
            &mut out,
            &mut cue,
            2,
            RATE,
            &mut recovery,
            None,
            &mut gain,
            None,
        );
    }
    assert!(
        page_faults() - before > 50,
        "playing untouched audio faults as it reaches each new page"
    );
}

#[test]
fn a_pinned_deck_stays_resident_when_the_system_reclaims_memory() {
    // "Keep loaded tracks in memory" (memory_pin.rs): the kernel may reclaim a deck's pages
    // under pressure (MADV_PAGEOUT asks for that now); a locked deck keeps them, so playing it
    // faults on no page. 5 s at 48 kHz is 1.8 MiB, inside the usual 8 MiB RLIMIT_MEMLOCK.
    let _serial = crate::memory_pin::TEST_SERIAL.lock();
    let audio = tone(5.0, RATE);
    let locked_before = crate::memory_pin::locked_bytes();
    let pinned = crate::memory_pin::pin_within(&audio.samples, u64::MAX);
    let start = (audio.samples.as_ptr() as usize).next_multiple_of(4096);
    let end = (audio.samples.as_ptr() as usize + audio.samples.len() * 4) & !4095;
    // SAFETY: the page-aligned range lies inside the deck's own private anonymous memory;
    // MADV_PAGEOUT is non-destructive (the pages read back unchanged).
    let reclaimed =
        unsafe { libc::madvise(start as *mut libc::c_void, end - start, libc::MADV_PAGEOUT) };
    let refusal = (reclaimed == -1)
        .then(|| std::io::Error::last_os_error().raw_os_error())
        .flatten();
    assert_eq!(
        (pinned, refusal),
        (true, Some(libc::EINVAL)),
        "(locked, the kernel's refusal to reclaim): an unlocked deck may be paged out"
    );
    let decks = decks();
    decks[2].lock().audio = Some(Arc::clone(&audio));
    decks[2].lock().loop_range = None;
    decks[2].lock().pos = 0.0;
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut cue = vec![0.0f32; FRAMES * 2];
    let mut recovery = stream_state();
    let mut gain = MasterGain::default();
    for _ in 0..64 {
        render_cue(
            &decks,
            &mut out,
            &mut cue,
            2,
            RATE,
            &mut recovery,
            None,
            &mut gain,
            None,
        );
    }
    let before = page_faults();
    for _ in 0..500 {
        render_cue(
            &decks,
            &mut out,
            &mut cue,
            2,
            RATE,
            &mut recovery,
            None,
            &mut gain,
            None,
        );
    }
    let faults = page_faults() - before;
    assert!(faults <= 8, "a pinned deck faulted {faults} times");
    drop(decks);
    drop(audio);
    assert!(
        crate::memory_pin::locked_bytes() <= locked_before + 8192,
        "unlocked before it was freed"
    );
}
