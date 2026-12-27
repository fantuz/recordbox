//! An explicit one-way stereo program feed for a two-DJ LAN session.

pub(crate) mod bridge;
mod transport;
mod ui;

pub(crate) use ui::Panel;

/// 2 ms of audio per packet (RBM2).
const PACKET_FRAMES: usize = 96;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Role {
    #[default]
    Host,
    Guest,
}

/// How much spare audio the host keeps for the guest's strip above what the link and both
/// audio devices have shown they need. The buffer itself adapts during the session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ReceiveBuffer {
    /// 1 ms spare (one network worker wake): a wired LAN with steady audio devices.
    LowLatency,
    /// 2 ms spare.
    #[default]
    Balanced,
    /// 10 ms spare: Wi-Fi, powerline or a busy network. Covers an 18 ms stall from the start.
    ExtraBuffering,
}

impl ReceiveBuffer {
    /// Spare frames at 48 kHz.
    const fn margin_frames(self) -> usize {
        match self {
            Self::LowLatency => 48,
            Self::Balanced => 96,
            Self::ExtraBuffering => 480,
        }
    }

    /// What a new session queues before the guest's strip starts, before the host's audio
    /// callback size is known: two packets plus two margins. The worker then keeps two
    /// margins above what the callback needs and settles down from there.
    const fn start_frames(self) -> usize {
        2 * PACKET_FRAMES + 2 * self.margin_frames()
    }
}
