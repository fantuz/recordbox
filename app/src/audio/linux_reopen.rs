//! Linux: whether reopening the output has to close the current stream first (#296).
//!
//! Recordbox builds the replacement stream before it drops the current one, so a new buffer
//! size, rate or channel pair plays on without a gap. That works only where ALSA lets the PCM
//! open a second time. A direct card PCM (`hw:`, `plughw:`) has a single playback substream on
//! most cards, so the second open fails with EBUSY ("device busy"). So do `sysdefault:` and
//! `front:` on a card whose ALSA configuration has no dmix. Sound servers (`default` through
//! PipeWire or PulseAudio, `pipewire`, `pulse`, `jack`) and `dmix` take a second client.
//!
//! [`closes_current`] decides by name where the name settles it, and otherwise asks ALSA: with
//! the current stream still open, a PCM that cannot open twice refuses a non-blocking open with
//! EBUSY. Only [`probe_open`] touches ALSA; the decisions are tested with scripted answers.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

/// How an output takes a second open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sharing {
    /// Only one stream at a time: close the current stream first.
    Single,
    /// More than one stream: the replacement opens before the current stream closes.
    Shared,
    /// The name does not say: ask ALSA.
    Ask,
}

/// A non-blocking test open of a PCM while the current stream is still open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Probe {
    /// EBUSY or EAGAIN: taken, by the current stream or another application.
    Busy,
    /// It opened (and was closed again).
    Opened,
    /// Another error: no answer either way, so nothing changes.
    Failed,
}

/// What the output name says about a second open. `ioplug`: whether the PCM was inspected as
/// an ioplug (a sound server), if it was.
pub(crate) fn sharing(label: &str, ioplug: Option<bool>) -> Sharing {
    if super::linux_reserve::direct_pcm(label).is_some() {
        return Sharing::Single;
    }
    if ioplug == Some(true) {
        return Sharing::Shared;
    }
    let base = label.split_once(':').map_or(label, |(base, _)| base);
    match label {
        "pipewire" | "pulse" | "jack" | "null" => Sharing::Shared,
        // A sound server's plugin, unless it was inspected as something else: plain ALSA's
        // `default` can be a card without dmix.
        "default" if ioplug.is_none() => Sharing::Shared,
        _ if base == "dmix" => Sharing::Shared,
        _ => Sharing::Ask,
    }
}

/// Whether the stream open on `current` has to close before `new` opens: either output takes
/// only one stream at a time.
pub(crate) fn closes_current(
    current: Option<&str>,
    new: Option<&str>,
    ioplug: impl Fn(&str) -> Option<bool>,
    mut probe: impl FnMut(&str) -> Probe,
) -> bool {
    let mut single = |label: Option<&str>| {
        label.is_some_and(|label| match sharing(label, ioplug(label)) {
            Sharing::Single => true,
            Sharing::Shared => false,
            Sharing::Ask => probe(label) == Probe::Busy,
        })
    };
    single(current) || single(new)
}

/// [`closes_current`] with what the realtime setup inspected and a test open through ALSA.
#[cfg(target_os = "linux")]
pub(crate) fn must_close_current(current: Option<&str>, new: Option<&str>) -> bool {
    closes_current(
        current,
        new,
        crate::live_env::audio_rt::inspected_ioplug,
        probe_open,
    )
}

/// Opens the playback PCM `label` without blocking and closes it again.
#[cfg(target_os = "linux")]
pub(crate) fn probe_open(label: &str) -> Probe {
    match alsa::pcm::PCM::new(label, alsa::Direction::Playback, true) {
        Ok(pcm) => {
            drop(pcm);
            Probe::Opened
        }
        Err(error) if matches!(error.errno(), libc::EBUSY | libc::EAGAIN) => Probe::Busy,
        Err(_) => Probe::Failed,
    }
}

#[cfg(test)]
#[path = "linux_reopen_tests.rs"]
mod tests;
