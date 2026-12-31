use super::{
    bridge::AudioBridge,
    transport::{other_version_hint, Phase, Session},
    ReceiveBuffer, Role,
};
use crate::audio::Player;
use crate::ui_kit::WorkspaceWindow as _;
use eframe::egui::{self, Context, Ui};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::Arc,
    time::{Duration, Instant},
};

const DEFAULT_PORT: u16 = 45_851;
const OPEN_OUTPUT_TIMEOUT: Duration = Duration::from_secs(8);

enum Endpoint {
    Host(SocketAddrV4, ReceiveBuffer),
    Guest {
        local: Option<Ipv4Addr>,
        host: SocketAddrV4,
        code: String,
    },
}

struct Request {
    endpoint: Endpoint,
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
    host_ip: String,
    host_addr: String,
    guest_code: String,
    guest_choose_ip: bool,
    guest_ip: String,
    host_buffer: ReceiveBuffer,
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
            .scroll([true, true])
            .show_workspace(ctx, "lan_mix", |ui| self.controls(ui, can_start));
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
                crate::applog::try_info("LAN Mix: audio output changed; ending session".into());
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
                self.error = Some("LAN Mix stopped. Check the LAN adapter and firewall, then start a new session.".into());
            }
        }

        if let Some(request) = self.request.as_ref() {
            if in_edit || Instant::now() >= request.deadline {
                crate::applog::try_info("LAN Mix: internal 48 kHz audio output unavailable".into());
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
        let (role, bridge, session) = match request.endpoint {
            Endpoint::Host(bind, buffer) => {
                let bridge = AudioBridge::with_buffer(Role::Host, buffer);
                // Keep a new source silent until the host brings it into the mix.
                bridge.set_muted(true);
                let session = Session::host(bind, Arc::clone(&bridge));
                (Role::Host, bridge, session)
            }
            Endpoint::Guest { local, host, code } => {
                let bridge = AudioBridge::new(Role::Guest);
                let session = Session::guest(local, host, &code, Arc::clone(&bridge));
                (Role::Guest, bridge, session)
            }
        };
        match session {
            Ok(session) => {
                self.running = Some(Running {
                    role,
                    session,
                    bridge,
                    attached: false,
                    gain: 1.0,
                    muted: true,
                })
            }
            Err(error) => {
                crate::applog::try_info(format!(
                    "LAN Mix {role:?}: could not start ({:?})",
                    error.kind()
                ));
                self.error = Some(format!("Could not start LAN Mix. {error}"));
            }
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
        ui.label("Mix with one guest on a trusted local network. Wired Ethernet gives the most stable connection. The pairing code authenticates the session. Audio travels unencrypted.");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.role, Role::Host, "Host");
            ui.selectable_value(&mut self.role, Role::Guest, "Guest");
        });

        egui::Grid::new("lan_mix_addresses")
            .num_columns(2)
            .show(ui, |ui| {
                if self.role == Role::Host {
                    let local = ui.label("Host LAN IPv4 address");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.host_ip)
                            .desired_width(150.0)
                            .char_limit(15),
                    )
                    .labelled_by(local.id);
                    ui.end_row();
                    let port = ui.label("Listen port");
                    ui.add(
                        egui::DragValue::new(self.port.get_or_insert(DEFAULT_PORT))
                            .range(1024..=u16::MAX),
                    )
                    .labelled_by(port.id);
                    ui.end_row();
                    let buffer = ui.label("Guest audio buffer");
                    egui::ComboBox::from_id_salt("lan_mix_buffer")
                        .selected_text(buffer_label(self.host_buffer))
                        .show_ui(ui, |ui| {
                            for choice in [
                                ReceiveBuffer::LowLatency,
                                ReceiveBuffer::Balanced,
                                ReceiveBuffer::ExtraBuffering,
                            ] {
                                ui.selectable_value(
                                    &mut self.host_buffer,
                                    choice,
                                    buffer_label(choice),
                                );
                            }
                        })
                        .response
                        .labelled_by(buffer.id);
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
                    ui.end_row();
                    ui.checkbox(&mut self.guest_choose_ip, "Set guest IPv4 manually");
                    if self.guest_choose_ip {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.guest_ip)
                                .desired_width(150.0)
                                .char_limit(15)
                                .hint_text("Guest LAN IPv4 address"),
                        );
                    } else {
                        ui.weak("Use the route to the host");
                    }
                }
                ui.end_row();
            });

        if self.role == Role::Host {
            ui.weak("More buffering tolerates uneven arrival and adds delay to the guest feed.");
        }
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
        let endpoint = match self.role {
            Role::Host => {
                let address = self
                    .host_ip
                    .trim()
                    .parse::<Ipv4Addr>()
                    .map_err(|_| "Enter the host computer’s LAN IPv4 address.")?;
                let port = self.port.unwrap_or(DEFAULT_PORT);
                Endpoint::Host(SocketAddrV4::new(address, port), self.host_buffer)
            }
            Role::Guest => {
                let host = self
                    .host_addr
                    .trim()
                    .parse::<SocketAddrV4>()
                    .map_err(|_| "Enter the host’s IPv4 address followed by its port.")?;
                let code = self.guest_code.trim();
                if code.len() != 32 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("Enter the 32-character pairing code from the host.");
                }
                let local = self
                    .guest_choose_ip
                    .then(|| {
                        self.guest_ip
                            .trim()
                            .parse::<Ipv4Addr>()
                            .map_err(|_| "Enter the guest computer’s LAN IPv4 address.")
                    })
                    .transpose()?;
                let code = code.to_owned();
                self.guest_code.clear();
                Endpoint::Guest { local, host, code }
            }
        };
        Ok(Request {
            endpoint,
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
        } else {
            ui.weak(format!(
                "Guest IPv4 · {}",
                running.session.local_addr().ip()
            ));
        }
        ui.label(match (running.role, status.phase) {
            (Role::Host, Phase::Waiting) if status.previously_connected => {
                "Guest disconnected · waiting for a guest"
            }
            (Role::Guest, Phase::Waiting) if status.previously_connected => {
                "Host connection lost · retrying"
            }
            (Role::Host, Phase::Waiting) => "Listening for a guest",
            (Role::Guest, Phase::Waiting) => "Waiting for an authenticated host reply",
            (Role::Host, Phase::Pairing) => "Guest authenticated · waiting for confirmation",
            (Role::Guest, Phase::Pairing) => "Host authenticated · confirming the connection",
            (Role::Host, Phase::Connected) => "Guest connected",
            (Role::Guest, Phase::Connected) => "Sending master audio",
            (_, Phase::Stopped | Phase::Failed) => "Session stopped",
        });
        if let (Phase::Waiting, Some(version)) = (status.phase, status.other_version) {
            ui.weak(other_version_hint(version));
        } else if status.phase == Phase::Waiting {
            let hint = match running.role {
                Role::Host if status.unverified_hello => "A join request could not be authenticated. Copy the current pairing code to the guest again.",
                Role::Host => "Use this address and code on the guest. If it cannot connect, allow recordbox on the host’s private network and check the UDP port.",
                Role::Guest if status.route_unavailable => "This adapter cannot reach the host. Check its LAN connection or restart the guest session with a different IPv4 address.",
                Role::Guest => "Check the host address, port and current code. Both computers must be on the same LAN. Check the host’s firewall if the address is correct.",
            };
            ui.weak(hint);
        }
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
                "Guest audio queued · {} ms (target {} ms, adapts to the link) · clock \
                 correction {:+} ppm",
                status.buffered_ms, status.target_ms, status.correction_ppm
            ));
            ui.weak(format!(
                "{} missing network packets · {} guest audio underruns",
                status.lost_packets,
                running.bridge.underruns()
            ));
        }
        if let Some(round_trip) = status.round_trip_ms {
            ui.weak(format!("Network round trip · {round_trip} ms"));
        }
    }
}

fn buffer_label(buffer: ReceiveBuffer) -> &'static str {
    match buffer {
        ReceiveBuffer::LowLatency => "Low latency (wired)",
        ReceiveBuffer::Balanced => "Balanced",
        ReceiveBuffer::ExtraBuffering => "Extra buffering (Wi-Fi)",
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
