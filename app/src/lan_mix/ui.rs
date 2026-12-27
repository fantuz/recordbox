use super::{
    bridge::AudioBridge,
    transport::{Phase, Session},
    Role,
};
use crate::audio::Player;
use eframe::egui::{self, Context, Ui};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::Arc,
    time::{Duration, Instant},
};

const DEFAULT_PORT: u16 = 45_851;
const OPEN_OUTPUT_TIMEOUT: Duration = Duration::from_secs(8);

struct Request {
    role: Role,
    bind: SocketAddrV4,
    guest: Option<(SocketAddrV4, String)>,
    deadline: Instant,
}

struct Running {
    role: Role,
    session: Session,
    bridge: Arc<AudioBridge>,
    attached: bool,
    gain: f32,
    muted: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.bridge.detach();
    }
}

#[derive(Default)]
pub(crate) struct Panel {
    open: bool,
    role: Role,
    local_ip: String,
    host_addr: String,
    guest_code: String,
    port: Option<u16>,
    request: Option<Request>,
    running: Option<Running>,
    error: Option<String>,
}

impl Panel {
    pub(crate) fn open(&mut self) {
        self.open = true;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn needs_output(&self) -> bool {
        self.request.is_some() || self.running.is_some()
    }

    pub(crate) fn stop(&mut self) {
        self.request = None;
        self.running = None;
        self.guest_code.clear();
    }

    pub(crate) fn window(&mut self, ctx: &Context, player: &Player, in_edit: bool) {
        if !self.open {
            return;
        }

        let ready = !in_edit && player.lan_mix_ready();
        let can_start = ready || (!in_edit && player.lan_mix_needs_wakeup());
        self.service(ready, in_edit);

        let mut open = self.open;
        egui::Window::new("LAN Mix")
            .id(egui::Id::new("lan_mix_window"))
            .open(&mut open)
            .default_width(350.0)
            .show(ctx, |ui| self.controls(ui, can_start));
        self.open = open;
        if !open {
            self.stop();
        }
        if self.needs_output() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn service(&mut self, ready: bool, in_edit: bool) {
        if let Some(running) = &self.running {
            if !ready || (running.attached && !running.bridge.is_attached()) {
                self.stop();
                self.error = Some(
                    "The audio output changed. Start a new LAN Mix session when it is ready."
                        .into(),
                );
            } else if matches!(
                running.session.status().phase,
                Phase::Stopped | Phase::Failed
            ) {
                self.stop();
                self.error =
                    Some("The LAN session stopped. Check the wired adapter and try again.".into());
            }
        }

        if let Some(request) = self.request.as_ref() {
            if in_edit || Instant::now() >= request.deadline {
                self.stop();
                self.error = Some("The internal 48 kHz audio output could not be opened.".into());
            } else if ready {
                if let Some(request) = self.request.take() {
                    self.launch(request);
                }
            }
        }

        if let Some(running) = self.running.as_mut() {
            let connected = running.session.status().phase == Phase::Connected;
            if connected && !running.attached {
                running.attached = running.bridge.attach();
            }
        }
    }

    fn launch(&mut self, request: Request) {
        let bridge = AudioBridge::new(request.role);
        // Keep a new source silent until the host brings it into the mix.
        if request.role == Role::Host {
            bridge.set_muted(true);
        }
        let session = match request.guest {
            Some((host, code)) => Session::guest(request.bind, host, &code, Arc::clone(&bridge)),
            None => Session::host(request.bind, Arc::clone(&bridge)),
        };
        match session {
            Ok(session) => {
                self.running = Some(Running {
                    role: request.role,
                    session,
                    bridge,
                    attached: false,
                    gain: 1.0,
                    muted: true,
                })
            }
            Err(error) => self.error = Some(format!("Could not start LAN Mix. {error}")),
        }
    }

    fn controls(&mut self, ui: &mut Ui, can_start: bool) {
        if let Some(error) = &self.error {
            ui.label(error);
        }
        if let Some(running) = &mut self.running {
            Self::session_controls(running, ui);
            if ui.button("End session").clicked() {
                self.stop();
            }
        } else if self.request.is_some() {
            ui.label("Opening the audio output…");
            if ui.button("Cancel").clicked() {
                self.stop();
            }
        } else {
            self.setup(ui, can_start);
        }
    }

    fn setup(&mut self, ui: &mut Ui, can_start: bool) {
        ui.label("Mix one guest over a trusted wired LAN. The pairing code authenticates the session. Audio on the LAN is unencrypted.");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.role, Role::Host, "Host");
            ui.selectable_value(&mut self.role, Role::Guest, "Guest");
        });

        egui::Grid::new("lan_mix_addresses")
            .num_columns(2)
            .show(ui, |ui| {
                let local = ui.label("This computer’s wired IPv4 address");
                ui.add(
                    egui::TextEdit::singleline(&mut self.local_ip)
                        .desired_width(150.0)
                        .char_limit(15),
                )
                .labelled_by(local.id);
                ui.end_row();
                if self.role == Role::Host {
                    let port = ui.label("Listen port");
                    ui.add(
                        egui::DragValue::new(self.port.get_or_insert(DEFAULT_PORT))
                            .range(1024..=u16::MAX),
                    )
                    .labelled_by(port.id);
                } else {
                    let host = ui.label("Host address and port");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.host_addr)
                            .desired_width(150.0)
                            .char_limit(21),
                    )
                    .labelled_by(host.id);
                    ui.end_row();
                    let code = ui.label("Pairing code");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.guest_code)
                            .desired_width(150.0)
                            .password(true)
                            .char_limit(32),
                    )
                    .labelled_by(code.id);
                }
                ui.end_row();
            });

        if !can_start {
            ui.weak("Use an internal 48 kHz audio output in Export or Performance mode.");
        }
        let label = match self.role {
            Role::Host => "Start hosting",
            Role::Guest => "Join and send master audio",
        };
        if ui
            .add_enabled(can_start, egui::Button::new(label))
            .clicked()
        {
            self.error = None;
            match self.request() {
                Ok(request) => self.request = Some(request),
                Err(error) => self.error = Some(error.into()),
            }
        }
    }

    fn request(&mut self) -> Result<Request, &'static str> {
        let address = self
            .local_ip
            .trim()
            .parse::<Ipv4Addr>()
            .map_err(|_| "Enter this computer’s wired IPv4 address.")?;
        let port = if self.role == Role::Host {
            self.port.unwrap_or(DEFAULT_PORT)
        } else {
            0
        };
        let guest = match self.role {
            Role::Host => None,
            Role::Guest => {
                let host = self
                    .host_addr
                    .trim()
                    .parse::<SocketAddrV4>()
                    .map_err(|_| "Enter the host’s IPv4 address followed by its port.")?;
                if self.guest_code.len() != 32
                    || !self.guest_code.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err("Enter the 32-character pairing code from the host.");
                }
                Some((host, std::mem::take(&mut self.guest_code)))
            }
        };
        Ok(Request {
            role: self.role,
            bind: SocketAddrV4::new(address, port),
            guest,
            deadline: Instant::now() + OPEN_OUTPUT_TIMEOUT,
        })
    }

    fn session_controls(running: &mut Running, ui: &mut Ui) {
        let status = running.session.status();
        if running.role == Role::Host {
            ui.horizontal(|ui| {
                let addr = running.session.local_addr().to_string();
                ui.label(format!("Host address · {addr}"));
                if ui.button("Copy address").clicked() {
                    ui.ctx().copy_text(addr);
                }
            });
            if let Some(code) = running.session.pairing_code() {
                ui.horizontal(|ui| {
                    ui.label("Pairing code");
                    ui.monospace(code);
                    if ui.button("Copy code").clicked() {
                        ui.ctx().copy_text(code.to_owned());
                    }
                });
            }
        }
        ui.label(match (running.role, status.phase) {
            (Role::Host, Phase::Waiting) => "Waiting for the guest",
            (Role::Guest, Phase::Waiting) => "Waiting for the host",
            (Role::Host, Phase::Connected) => "Guest connected",
            (Role::Guest, Phase::Connected) => "Sending master audio",
            (_, Phase::Stopped | Phase::Failed) => "Session stopped",
        });
        if running.role == Role::Host {
            if ui
                .add(egui::Slider::new(&mut running.gain, 0.0..=1.0).text("Guest level"))
                .changed()
            {
                running.bridge.set_gain(running.gain);
            }
            if ui.checkbox(&mut running.muted, "Mute guest").changed() {
                running.bridge.set_muted(running.muted);
            }
            ui.weak(format!(
                "Audio buffered · {} ms · {} missing packets",
                status.buffered_ms, status.lost_packets
            ));
        }
        if let Some(round_trip) = status.round_trip_ms {
            ui.weak(format!("Network round trip · {round_trip} ms"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_the_panel_does_not_request_audio_or_start_a_session() {
        let mut panel = Panel::default();
        panel.open();
        panel.service(false, false);
        assert!(panel.open);
        assert!(!panel.needs_output());
        assert!(panel.running.is_none());
    }
}
