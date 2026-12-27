//! An explicit one-way stereo program feed for a two-DJ LAN session.

pub(crate) mod bridge;
mod transport;
mod ui;

pub(crate) use ui::Panel;

const PACKET_FRAMES: usize = 240;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Role {
    #[default]
    Host,
    Guest,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ReceiveBuffer {
    LowLatency,
    #[default]
    Balanced,
    ExtraBuffering,
}

impl ReceiveBuffer {
    fn prime_ms(self) -> usize {
        match self {
            Self::LowLatency => 10,
            Self::Balanced => 15,
            Self::ExtraBuffering => 25,
        }
    }

    fn target_ms(self) -> usize {
        self.prime_ms() + 5
    }
}
