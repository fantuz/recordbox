//! An explicit one-way stereo program feed for a two-DJ LAN session.

pub(crate) mod bridge;
mod transport;
mod ui;

pub(crate) use ui::Panel;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Role {
    #[default]
    Host,
    Guest,
}
