//! Interfaz gráfica (egui): estado, nivel, ganancia, cómo conectar el celular
//! (QR, IP, USB), emparejamiento y celulares de confianza.
//!
//! En Windows, el mismo programa hace de instalador la primera vez (ver
//! [`crate::win_install`]).

use std::sync::mpsc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Color32, RichText, Sense, Vec2};
use phonemic_crypto::{Identity, TrustedDevice, format_sas};
use phonemic_net::{PairingPrompt, ServerEvent};
use serde::{Deserialize, Serialize};

use crate::adb::{UsbSnapshot, UsbState};
use crate::cue;
use crate::discovery;
use crate::engine::{Engine, EngineConfig, describe_stream};
use crate::hotkey::{self, HotkeyStatus, Hotkeys};
use crate::meter::{StreamStats, db_to_gain, to_dbfs};
use crate::output::{self, Output, OutputStatus};
use crate::paths;
use crate::receiver::{RING_CAPACITY, RxStatus};
use crate::self_update::{self, Progress, SharedProgress};
use crate::update::{self, SharedUpdate};

const GREEN: Color32 = Color32::from_rgb(0x2A, 0xA8, 0x7A);
const AMBER: Color32 = Color32::from_rgb(0xE0, 0xA0, 0x30);
const RED: Color32 = Color32::from_rgb(0xD9, 0x53, 0x4F);
const GREY: Color32 = Color32::from_rgb(0x88, 0x88, 0x88);
const VB_CABLE_URL: &str = "https://vb-audio.com/Cable/";
const REPO_URL: &str = "https://github.com/pateshito/phonemic";

/// Preferencias guardadas en `settings.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    gain_db: f32,
    /// Tecla para silenciar elegida en la ventana (Windows y X11), p. ej. "Ctrl+Alt+M".
    mute_hotkey: Option<String>,
    /// Wayland: usar el atajo del escritorio (él recuerda la tecla).
    system_hotkey: bool,
    /// Sonido al silenciar y al reactivar.
    mute_sound: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { gain_db: 0.0, mute_hotkey: None, system_hotkey: false, mute_sound: true }
    }
}

impl Settings {
    fn load() -> Self {
        std::fs::read(paths::settings_path())
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let path = paths::settings_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(data) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(path, data);
        }
    }
}

/// Qué pantalla se muestra.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Main,
    /// Windows: ofrecer instalar (o actualizar) la copia que se está corriendo.
    Install,
    /// Windows: confirmar la desinstalación (`--uninstall`).
    Uninstall,
}

/// Opciones de arranque que vienen de la línea de comandos.
pub struct GuiOptions {
    pub screen: Screen,
    pub engine: EngineConfig,
}

/// Código QR ya calculado (módulos oscuros) para no rehacerlo en cada cuadro.
struct Qr {
    uri: String,
    width: usize,
    dark: Vec<bool>,
}

struct Activity {
    at: Instant,
    text: String,
}

/// Lo que está en marcha en la pantalla principal.
struct Running {
    engine: Engine,
    _output: Output,
    output_status: output::SharedStatus,
}

pub struct PhoneMicApp {
    screen: Screen,
    engine_cfg: EngineConfig,
    running: Option<Running>,
    start_error: Option<String>,
    stats: Arc<StreamStats>,
    events_rx: Option<mpsc::Receiver<ServerEvent>>,
    settings: Settings,

    pairing: Option<PairingPrompt>,
    /// Código que hay que confirmar en el celular (este PC ya lo conocía).
    show_code: Option<(String, String, Instant)>,
    activity: Vec<Activity>,

    update: Option<SharedUpdate>,
    update_progress: SharedProgress,
    /// Es la copia instalada, la única que sabe actualizarse sola.
    can_update: bool,
    /// Versión cuyo aviso se cerró (vuelve a salir al abrir PhoneMic otra vez).
    dismissed_update: Option<String>,

    hotkeys: Option<Hotkeys>,
    /// Esperando a que el usuario pulse la combinación nueva.
    capturing: bool,
    hotkey_error: Option<String>,
    mute_sound: Arc<AtomicBool>,
    /// Lo último que se puso en el título de la ventana.
    title_muted: bool,

    level_db: f32,
    status: RxStatus,
    usb: UsbSnapshot,
    trusted: Vec<TrustedDevice>,
    ips: Vec<(String, std::net::Ipv4Addr)>,
    qr: Option<Qr>,
    last_slow_refresh: Option<Instant>,

    // Pantallas de instalación (Windows).
    #[cfg_attr(not(windows), allow(dead_code))]
    desktop_shortcut: bool,
    #[cfg_attr(not(windows), allow(dead_code))]
    remove_settings: bool,
    install_error: Option<String>,
    uninstalled: bool,
}

impl PhoneMicApp {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: GuiOptions) -> Self {
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        cc.egui_ctx.set_global_style(style);

        let mut app = Self {
            screen: opts.screen,
            engine_cfg: opts.engine,
            running: None,
            start_error: None,
            stats: Arc::new(StreamStats::default()),
            events_rx: None,
            settings: Settings::load(),
            pairing: None,
            show_code: None,
            activity: Vec::new(),
            update: None,
            update_progress: Arc::new(Mutex::new(Progress::Idle)),
            can_update: self_update::running_installed(),
            dismissed_update: None,
            hotkeys: None,
            capturing: false,
            hotkey_error: None,
            mute_sound: Arc::default(),
            title_muted: false,
            level_db: -96.0,
            status: RxStatus::default(),
            usb: UsbSnapshot::default(),
            trusted: Vec::new(),
            ips: Vec::new(),
            qr: None,
            last_slow_refresh: None,
            desktop_shortcut: true,
            remove_settings: false,
            install_error: None,
            uninstalled: false,
        };
        if app.screen == Screen::Main {
            app.start(&cc.egui_ctx);
        }
        if app.screen != Screen::Uninstall {
            let repaint = cc.egui_ctx.clone();
            app.update = Some(update::spawn_checker(move || repaint.request_repaint()));
        }
        app
    }

    /// Arranca la salida de audio y el motor de red.
    fn start(&mut self, ctx: &egui::Context) {
        if self.running.is_some() {
            return;
        }
        self.stats.set_gain(db_to_gain(self.settings.gain_db));
        let identity = match Identity::load_or_generate(&paths::identity_path()) {
            Ok(i) => i,
            Err(e) => {
                self.start_error = Some(format!("no se pudo leer {}: {e}", paths::identity_path().display()));
                return;
            }
        };
        let (producer, consumer) = rtrb::RingBuffer::<f32>::new(RING_CAPACITY);
        let out = output::start(consumer, self.stats.clone());
        let (tx, rx) = mpsc::channel();
        let repaint = ctx.clone();
        let engine = Engine::start(&self.engine_cfg, identity, producer, self.stats.clone(), move |ev| {
            let _ = tx.send(ev);
            repaint.request_repaint();
        });
        match engine {
            Ok(engine) => {
                self.events_rx = Some(rx);
                self.running = Some(Running {
                    engine,
                    output_status: out.status.clone(),
                    _output: out,
                });
                self.start_error = None;
                self.mute_sound.store(self.settings.mute_sound, Ordering::Relaxed);
                cue::spawn(&self.stats, self.mute_sound.clone());
                self.start_hotkeys(ctx);
            }
            Err(e) => self.start_error = Some(format!("{e:#}")),
        }
    }

    fn start_hotkeys(&mut self, ctx: &egui::Context) {
        let (stats, repaint) = (self.stats.clone(), ctx.clone());
        let mut hotkeys = Hotkeys::new(Arc::new(move || {
            log::info!("{} con la tecla", if stats.toggle_muted() { "silenciado" } else { "micrófono reactivado" });
            repaint.request_repaint();
        }));
        if hotkeys.system_managed() {
            if self.settings.system_hotkey {
                hotkeys.enable_system();
            }
        } else if let Some(key) = &self.settings.mute_hotkey
            && let Err(e) = hotkeys.set_local(Some(key))
        {
            self.hotkey_error = Some(format!("No se pudo usar {key}: {e}"));
        }
        self.hotkeys = Some(hotkeys);
    }

    fn log(&mut self, text: impl Into<String>) {
        self.activity.push(Activity {
            at: Instant::now(),
            text: text.into(),
        });
        if self.activity.len() > 8 {
            self.activity.remove(0);
        }
    }

    fn poll_events(&mut self) {
        let Some(rx) = &self.events_rx else { return };
        let events: Vec<ServerEvent> = rx.try_iter().collect();
        for ev in events {
            match ev {
                ServerEvent::PairingRequest(p) => {
                    if p.needs_answer {
                        self.pairing = Some(p);
                    } else {
                        self.show_code = Some((p.peer_name.clone(), format_sas(p.sas), Instant::now()));
                    }
                }
                ServerEvent::Paired { name, .. } => {
                    self.show_code = None;
                    self.log(format!("Emparejado con {name}"));
                    self.last_slow_refresh = None;
                }
                ServerEvent::Streaming { name, config, .. } => {
                    self.show_code = None;
                    self.log(format!("{name} conectado: {}", describe_stream(&config)));
                }
                ServerEvent::Disconnected { name, reason } => {
                    // El evento puede ser de otra conexión (p. ej. la vieja del mismo
                    // celular): la pregunta en curso se cierra sola más abajo, cuando
                    // termina *su* conexión.
                    if self.show_code.as_ref().is_some_and(|(n, _, _)| *n == name) {
                        self.show_code = None;
                    }
                    let why = friendly_reason(&reason);
                    self.log(format!("{name} se desconectó{why}"));
                }
                ServerEvent::Listening { .. } | ServerEvent::Connecting { .. } | ServerEvent::Muted { .. } => {}
            }
        }
        // El celular canceló o se cortó mientras se mostraba la pregunta.
        if self.pairing.as_ref().is_some_and(|p| p.reply.is_closed()) {
            self.pairing = None;
        }
        if self.show_code.as_ref().is_some_and(|(_, _, t)| t.elapsed() > Duration::from_secs(60)) {
            self.show_code = None;
        }
    }

    fn refresh(&mut self) {
        let Some(r) = &self.running else { return };
        // VU con caída suave (≈ 20 dB/s).
        let peak = to_dbfs(self.stats.take_peak());
        self.level_db = if peak > self.level_db { peak } else { (self.level_db - 2.0).max(peak) };
        self.status = r.engine.receiver.status();
        self.usb = r.engine.usb.lock().unwrap_or_else(|e| e.into_inner()).clone();

        let slow_due = self.last_slow_refresh.is_none_or(|t| t.elapsed() > Duration::from_secs(3));
        if slow_due {
            self.last_slow_refresh = Some(Instant::now());
            self.trusted = r.engine.server.trusted_devices();
            self.trusted.sort_by_key(|d| std::cmp::Reverse(d.last_seen));
            let ips = discovery::local_ipv4();
            if ips != self.ips || self.qr.is_none() {
                self.qr = ips.first().and_then(|(_, ip)| {
                    let uri = discovery::connect_uri(*ip, &r.engine.server_name, r.engine.port, &r.engine.fingerprint);
                    let code = qrcode::QrCode::new(uri.as_bytes()).ok()?;
                    let width = code.width();
                    let dark = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
                    Some(Qr { uri, width, dark })
                });
                self.ips = ips;
            }
        }
    }
}

impl eframe::App for PhoneMicApp {
    /// Corre también con la ventana minimizada: el título (barra de tareas) dice si
    /// la tecla global silenció.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let muted = self.stats.is_muted();
        if muted != self.title_muted {
            self.title_muted = muted;
            let title = if muted { "PhoneMic (silenciado)" } else { "PhoneMic" };
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.into()));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_events();
        self.refresh();
        egui::CentralPanel::default().show(ui, |ui| match self.screen {
            Screen::Main => {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.main_ui(ui));
            }
            Screen::Install => self.install_ui(ui),
            Screen::Uninstall => self.uninstall_ui(ui),
        });
        self.pairing_modal(&ctx);
        // El VU necesita ~15 cuadros por segundo; sin ventana visible eframe no llama a `ui`.
        ctx.request_repaint_after(Duration::from_millis(66));
    }
}

// ---------------------------------------------------------------- pantalla principal

impl PhoneMicApp {
    fn main_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("PhoneMic").size(24.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.hyperlink_to(RichText::new("Ayuda").small(), REPO_URL);
                ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).small().color(GREY));
            });
        });
        ui.add_space(2.0);

        self.update_card(ui);
        if let Some(err) = self.start_error.clone() {
            self.error_box(ui, &err);
            return;
        }
        let Some(out_status) = self.running.as_ref().map(|r| r.output_status.lock().unwrap_or_else(|e| e.into_inner()).clone()) else {
            return;
        };

        self.status_card(ui);
        ui.add_space(6.0);
        self.output_card(ui, &out_status);
        ui.add_space(6.0);
        self.connect_card(ui);
        ui.add_space(6.0);
        self.trusted_card(ui);
        if !self.activity.is_empty() {
            ui.add_space(6.0);
            egui::CollapsingHeader::new("Actividad").default_open(false).show(ui, |ui| {
                for a in self.activity.iter().rev() {
                    ui.label(format!("hace {} · {}", ago(a.at.elapsed().as_secs()), a.text));
                }
            });
        }
    }

    fn update_card(&mut self, ui: &mut egui::Ui) {
        let Some(u) = self.update.as_ref().and_then(|u| u.lock().unwrap_or_else(|e| e.into_inner()).clone()) else {
            return;
        };
        if self.dismissed_update.as_ref() == Some(&u.version) {
            return;
        }
        let progress = self.update_progress.lock().unwrap_or_else(|e| e.into_inner()).clone();
        card(ui, |ui| match &progress {
            Progress::Idle | Progress::Failed(_) => {
                ui.label(RichText::new(format!("Hay una versión nueva: {}", u.version)).strong().color(GREEN));
                if let Progress::Failed(why) = &progress {
                    ui.label(RichText::new(format!("No se pudo actualizar: {why}")).color(RED));
                } else if self.can_update && !cfg!(windows) {
                    ui.label(RichText::new("Se compila en tu PC: tarda unos minutos y puedes seguir usando PhoneMic.").color(GREY));
                }
                ui.horizontal(|ui| {
                    if self.can_update {
                        let label = if progress == Progress::Idle { "Actualizar" } else { "Reintentar" };
                        if ui.button(RichText::new(label).strong()).clicked() {
                            self_update::start(u.clone(), self.update_progress.clone());
                        }
                    }
                    if ui.button("Ver en GitHub").clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(&u.page));
                    }
                    if ui.button("Ahora no").clicked() {
                        self.dismissed_update = Some(u.version.clone());
                    }
                });
            }
            Progress::Downloading(done) => {
                ui.label(RichText::new(format!("Descargando PhoneMic {}…", u.version)).strong());
                match done {
                    Some(f) => ui.add(egui::ProgressBar::new(*f).show_percentage()),
                    None => ui.spinner(),
                };
            }
            Progress::Installing(since) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(format!("Instalando PhoneMic {}…", u.version)).strong());
                });
                if !cfg!(windows) {
                    let secs = since.elapsed().as_secs();
                    ui.label(
                        RichText::new(format!(
                            "Compilando ({}:{:02}). Tarda unos minutos; puedes seguir usando PhoneMic.",
                            secs / 60,
                            secs % 60
                        ))
                        .color(GREY),
                    );
                }
            }
            Progress::Ready => {
                ui.label(RichText::new(format!("PhoneMic {} está instalado", u.version)).strong().color(GREEN));
                ui.label("Reinicia para usarlo. El celular se vuelve a conectar solo.");
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Reiniciar ahora").strong()).clicked() {
                        match self_update::relaunch() {
                            Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                            Err(e) => {
                                *self.update_progress.lock().unwrap_or_else(|e| e.into_inner()) = Progress::Failed(format!("{e:#}"));
                            }
                        }
                    }
                    if ui.button("Después").clicked() {
                        self.dismissed_update = Some(u.version.clone());
                    }
                });
            }
        });
        ui.add_space(6.0);
    }

    fn error_box(&self, ui: &mut egui::Ui, err: &str) {
        card(ui, |ui| {
            ui.label(RichText::new("No se pudo iniciar PhoneMic").strong().color(RED));
            ui.label(err);
            if err.contains("puerto") {
                ui.label("Probablemente ya hay otro PhoneMic abierto (revisa la bandeja o el administrador de tareas).");
            }
        });
    }

    fn status_card(&mut self, ui: &mut egui::Ui) {
        card(ui, |ui| {
            let (color, title, detail) = match (&self.status.peer, self.status.playing) {
                (Some(peer), true) => (
                    GREEN,
                    format!("Recibiendo audio de {peer}"),
                    self.status.config.as_ref().map(describe_stream),
                ),
                (Some(peer), false) => (AMBER, format!("Conectado a {peer}"), Some("Esperando audio…".to_string())),
                (None, _) if self.pairing.is_some() || self.show_code.is_some() => {
                    (AMBER, "Emparejando…".to_string(), None)
                }
                (None, _) => (
                    GREY,
                    "Esperando al celular".to_string(),
                    Some("Abre PhoneMic en el celular y toca Conectar.".to_string()),
                ),
            };
            let muted = self.stats.is_muted();
            ui.horizontal(|ui| {
                dot(ui, if muted { RED } else { color });
                ui.label(RichText::new(title).size(17.0).strong());
            });
            if muted {
                ui.label(RichText::new("Micrófono silenciado: tus apps no reciben audio.").strong().color(RED));
            }
            if let Some(d) = detail {
                ui.label(RichText::new(d).color(GREY));
            }
            if let Some((name, code, _)) = &self.show_code {
                ui.add_space(4.0);
                ui.label(format!("Confirma en el celular ({name}) que aparece el código:"));
                ui.label(RichText::new(code).size(28.0).strong().monospace());
            }

            ui.add_space(6.0);
            // En su propia fila: el nombre del celular puede ocupar todo el ancho.
            let (label, hint) = if muted {
                ("Activar micrófono", "Tus apps vuelven a recibir el audio")
            } else {
                ("Silenciar", "Tus apps reciben silencio; el celular sigue conectado y también se ve silenciado")
            };
            let mut button = egui::Button::new(RichText::new(label).size(15.0).strong());
            if muted {
                button = button.fill(RED);
            }
            if ui.add_sized([ui.available_width(), 32.0], button).on_hover_text(hint).clicked() {
                self.stats.toggle_muted();
            }
            self.hotkey_row(ui);
            let sound = ui
                .checkbox(&mut self.settings.mute_sound, "Sonido al silenciar y al reactivar")
                .on_hover_text("Solo lo oyes tú: no sale por el micrófono");
            if sound.changed() {
                self.mute_sound.store(self.settings.mute_sound, Ordering::Relaxed);
                self.settings.save();
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Nivel");
                vu_meter(ui, self.level_db);
                ui.label(RichText::new(format!("{:>5.0} dB", self.level_db.max(-60.0))).monospace());
            });
            ui.horizontal(|ui| {
                ui.label("Ganancia");
                let r = ui.add(egui::Slider::new(&mut self.settings.gain_db, -20.0..=20.0).suffix(" dB").step_by(1.0));
                if r.changed() {
                    self.stats.set_gain(db_to_gain(self.settings.gain_db));
                }
                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                    self.settings.save();
                }
            });

            if self.status.peer.is_some() {
                egui::CollapsingHeader::new("Detalles técnicos").default_open(false).show(ui, |ui| {
                    let s = &self.status;
                    let total = s.stats.received + s.stats.lost;
                    let loss = if total == 0 { 0.0 } else { s.stats.lost as f64 * 100.0 / total as f64 };
                    egui::Grid::new("details").num_columns(2).spacing([16.0, 2.0]).show(ui, |ui| {
                        ui.label("Retardo del colchón");
                        ui.label(format!("{} ms (objetivo {:.0} ms)", s.delay_ms, s.target_ms));
                        ui.end_row();
                        ui.label("Variación de la red");
                        ui.label(format!("{:.1} ms", s.jitter_ms));
                        ui.end_row();
                        ui.label("Paquetes perdidos");
                        ui.label(format!("{loss:.1} % (recuperados con FEC: {})", s.stats.fec_available));
                        ui.end_row();
                        ui.label("Diferencia de relojes");
                        ui.label(format!("{:+.0} ppm", s.drift_ppm));
                        ui.end_row();
                        ui.label("Cortes de audio");
                        ui.label(format!("{} muestras", self.stats.underrun_samples()));
                        ui.end_row();
                    });
                });
            }
        });
    }

    /// Tecla global para silenciar: cuál es y cómo cambiarla.
    fn hotkey_row(&mut self, ui: &mut egui::Ui) {
        let Some(hotkeys) = &mut self.hotkeys else { return };
        let system = hotkeys.system_managed();
        let status = hotkeys.status();

        if self.capturing {
            let pressed = ui.input(hotkey::pressed_combination);
            if let Some((key, physical, mods)) = pressed {
                if key == egui::Key::Escape {
                    self.capturing = false;
                } else {
                    match hotkey::accelerator(key, physical, mods) {
                        Ok(accel) => {
                            self.capturing = false;
                            match hotkeys.set_local(Some(&accel)) {
                                Ok(()) => {
                                    self.hotkey_error = None;
                                    self.settings.mute_hotkey = Some(accel);
                                    self.settings.save();
                                }
                                Err(e) => self.hotkey_error = Some(format!("No se pudo usar {accel}: {e}")),
                            }
                        }
                        Err(e) => self.hotkey_error = Some(e.into()),
                    }
                }
            }
        }

        let (mut change, mut remove) = (false, false);
        ui.horizontal_wrapped(|ui| {
            if self.capturing {
                ui.label(RichText::new("Pulsa la tecla o combinación…").strong().color(AMBER));
                if ui.small_button("Cancelar").clicked() {
                    self.capturing = false;
                }
                return;
            }
            match &status {
                HotkeyStatus::Off | HotkeyStatus::Error(_) => {
                    ui.label("Tecla para silenciar: ninguna");
                    change = ui
                        .small_button("Elegir tecla")
                        .on_hover_text("Funciona aunque estés en un juego o en otra ventana")
                        .clicked();
                }
                HotkeyStatus::Waiting => {
                    ui.label(RichText::new("Elige la tecla en el diálogo del sistema…").color(AMBER));
                }
                HotkeyStatus::Active(key) => {
                    ui.label("Tecla para silenciar:");
                    ui.label(RichText::new(key).strong());
                    change = ui.small_button("Cambiar").clicked();
                    remove = ui.small_button("Quitar").clicked();
                }
                HotkeyStatus::Unassigned => {
                    ui.label(RichText::new("El atajo no tiene ninguna tecla asignada.").color(AMBER));
                    change = ui.small_button("Asignar").clicked();
                    remove = ui.small_button("Quitar").clicked();
                }
            }
        });
        if change {
            self.hotkey_error = None;
            if !system {
                self.capturing = true;
            } else {
                match status {
                    HotkeyStatus::Active(_) | HotkeyStatus::Unassigned => hotkeys.configure_system(),
                    _ => hotkeys.enable_system(),
                }
                self.settings.system_hotkey = true;
                self.settings.save();
            }
        }
        if remove {
            self.hotkey_error = None;
            if system {
                hotkeys.disable_system();
                self.settings.system_hotkey = false;
            } else {
                let _ = hotkeys.set_local(None);
                self.settings.mute_hotkey = None;
            }
            self.settings.save();
        }
        let error = match &status {
            HotkeyStatus::Error(e) => Some(e),
            _ => self.hotkey_error.as_ref(),
        };
        if let Some(e) = error {
            ui.label(RichText::new(e).small().color(RED));
        }
    }

    fn output_card(&mut self, ui: &mut egui::Ui, out_status: &OutputStatus) {
        card(ui, |ui| match out_status {
            OutputStatus::Starting => {
                ui.label("Preparando el micrófono…");
            }
            OutputStatus::Ready(name) => {
                ui.label(RichText::new("Cómo usarlo").strong());
                ui.horizontal_wrapped(|ui| {
                    ui.label("En Discord, OBS, Meet, etc., elige");
                    ui.label(RichText::new(name).strong());
                    ui.label("como micrófono.");
                });
                if cfg!(windows) {
                    ui.label(
                        RichText::new("No elijas \"CABLE Input\" como altavoz: es por donde PhoneMic manda el audio.")
                            .small()
                            .color(GREY),
                    );
                }
            }
            OutputStatus::CableMissing => {
                ui.label(RichText::new("Falta instalar VB-CABLE").strong().color(AMBER));
                ui.label(
                    "Windows no deja que un programa cree un micrófono por su cuenta. VB-CABLE es un \
                     driver gratuito que hace de puente: PhoneMic le manda el audio y tus apps lo ven \
                     como el micrófono \"CABLE Output\".",
                );
                ui.add_space(4.0);
                if ui.button("Descargar VB-CABLE (vb-audio.com)").clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(VB_CABLE_URL));
                }
                ui.label("1. Descomprime el .zip que se descarga.");
                ui.label("2. Clic derecho en VBCABLE_Setup_x64.exe > Ejecutar como administrador > Install Driver.");
                ui.label("3. Si te lo pide, reinicia el PC. PhoneMic lo detecta solo.");
            }
            OutputStatus::Error(e) => {
                ui.label(RichText::new("El micrófono no funciona").strong().color(RED));
                ui.label(e);
                if cfg!(target_os = "linux") {
                    ui.label("¿Está corriendo PipeWire? Prueba: systemctl --user status pipewire");
                }
            }
        });
    }

    fn connect_card(&mut self, ui: &mut egui::Ui) {
        let Some(r) = &self.running else { return };
        let (name, port, fp) = (r.engine.server_name.clone(), r.engine.port, r.engine.fingerprint.clone());
        let mdns_error = r.engine.mdns_error.clone();
        card(ui, |ui| {
            ui.label(RichText::new("Conectar un celular").strong());
            ui.add_space(2.0);
            ui.label(RichText::new("Por Wi-Fi (misma red)").strong().color(GREEN));
            ui.horizontal(|ui| {
                if let Some(qr) = &self.qr {
                    qr_widget(ui, qr, 150.0).on_hover_text(&qr.uri);
                }
                ui.vertical(|ui| {
                    ui.label("En la app elige Wi-Fi y toca «Escanear QR del PC», o elige este PC en la lista:");
                    ui.label(RichText::new(&name).strong());
                    match self.ips.first() {
                        Some((_, ip)) => {
                            ui.label(format!("IP para escribirla a mano: {ip}"));
                        }
                        None => {
                            ui.label(RichText::new("No hay ninguna red activa.").color(AMBER));
                        }
                    }
                    for (iface, ip) in self.ips.iter().skip(1) {
                        ui.label(RichText::new(format!("otra red: {ip} ({iface})")).small().color(GREY));
                    }
                    if port != phonemic_protocol::DEFAULT_PORT {
                        ui.label(format!("Puerto {port}"));
                    }
                    ui.label(RichText::new(format!("Huella del PC: {fp}")).small().color(GREY));
                });
            });
            if mdns_error.is_some() {
                ui.label(
                    RichText::new("No se pudo anunciar en la red: la app no verá el PC en la lista (usa el QR o la IP).")
                        .small()
                        .color(AMBER),
                );
            }
            ui.label(
                RichText::new(if cfg!(windows) {
                    "Si no conecta, permite PhoneMic en el Firewall de Windows (redes privadas)."
                } else {
                    "Si no conecta, abre en el firewall el puerto 47820 (TCP y UDP) y 5353/udp."
                })
                .small()
                .color(GREY),
            );

            ui.add_space(6.0);
            ui.label(RichText::new("Por cable USB (menor latencia)").strong().color(GREEN));
            self.usb_status(ui);
        });
    }

    fn usb_status(&self, ui: &mut egui::Ui) {
        if !self.engine_cfg.adb {
            ui.label(RichText::new("Desactivado (--no-adb).").color(GREY));
            return;
        }
        if self.usb.adb.is_none() {
            ui.label("Para usar el cable hacen falta las herramientas de Android (adb):");
            if cfg!(windows) {
                ui.horizontal_wrapped(|ui| {
                    ui.label("descarga");
                    ui.hyperlink_to("SDK Platform-Tools para Windows", "https://developer.android.com/tools/releases/platform-tools");
                    ui.label("y descomprime la carpeta platform-tools dentro de");
                });
                ui.label(RichText::new(install_dir_hint()).monospace());
            } else {
                ui.label(RichText::new("sudo pacman -S android-tools   (o apt/dnf install adb)").monospace());
            }
            ui.label(RichText::new("PhoneMic lo detecta solo en unos segundos.").small().color(GREY));
            return;
        }
        if self.usb.adb_failed {
            ui.label(RichText::new("adb no responde; reintentando…").color(AMBER));
            return;
        }
        if self.usb.phones.is_empty() {
            ui.label("Conecta el celular por cable con la depuración USB activada.");
            ui.label(
                RichText::new("Ajustes > Opciones de desarrollador > Depuración USB.")
                    .small()
                    .color(GREY),
            );
            return;
        }
        for p in &self.usb.phones {
            let (color, text) = match &p.state {
                UsbState::Ready => (GREEN, format!("{}: listo. En la app elige USB y toca Conectar.", p.model)),
                UsbState::Unauthorized => (
                    AMBER,
                    format!("{}: desbloquéalo y acepta \"¿Permitir depuración USB?\".", p.model),
                ),
                UsbState::Failed(e) => (RED, format!("{}: no se pudo crear el túnel ({e}).", p.model)),
                UsbState::Other(s) => (GREY, format!("{}: {s}", p.model)),
            };
            ui.horizontal_wrapped(|ui| {
                dot(ui, color);
                ui.label(text);
            });
        }
    }

    fn trusted_card(&mut self, ui: &mut egui::Ui) {
        let Some(r) = &self.running else { return };
        let server = r.engine.server.clone();
        card(ui, |ui| {
            ui.label(RichText::new("Celulares emparejados").strong());
            if self.trusted.is_empty() {
                ui.label(
                    RichText::new("Ninguno todavía. La primera vez el PC y el celular muestran el mismo código.")
                        .color(GREY),
                );
                return;
            }
            let now = unix_now();
            let mut forget = None;
            egui::Grid::new("trusted").num_columns(3).spacing([12.0, 4.0]).show(ui, |ui| {
                for d in &self.trusted {
                    ui.label(&d.name);
                    ui.label(
                        RichText::new(format!("visto hace {}", ago(now.saturating_sub(d.last_seen))))
                            .small()
                            .color(GREY),
                    )
                    .on_hover_text(format!("Huella: {}", d.fingerprint));
                    if ui
                        .small_button("Olvidar")
                        .on_hover_text("Tendrá que emparejarse de nuevo con el código")
                        .clicked()
                    {
                        forget = Some(d.fingerprint.clone());
                    }
                    ui.end_row();
                }
            });
            if let Some(fp) = forget {
                server.forget(&fp);
                self.last_slow_refresh = None;
                self.log("Se olvidó un celular");
            }
        });
    }

    fn pairing_modal(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.pairing else { return };
        let code = format_sas(p.sas);
        let (name, fp) = (p.peer_name.clone(), p.fingerprint.clone());
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("pairing")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(RichText::new("Emparejar un celular nuevo").size(18.0).strong());
            ui.add_space(4.0);
            ui.label(format!("\"{name}\" quiere conectarse. ¿El celular muestra este mismo código?"));
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(&code).size(38.0).strong().monospace());
            });
            ui.label(RichText::new(format!("Huella: {fp}")).small().color(GREY));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Sí, coincide").strong()).clicked() {
                    answer = Some(true);
                }
                if ui.button("No coincide").clicked() {
                    answer = Some(false);
                }
            });
            ui.label(
                RichText::new("Si el código es distinto, alguien podría estar interceptando la conexión.")
                    .small()
                    .color(GREY),
            );
        });
        if let Some(a) = answer
            && let Some(p) = self.pairing.take()
        {
            let _ = p.reply.send(a);
            self.log(if a {
                format!("Aceptado: {name}. Confirma también en el celular.")
            } else {
                format!("Rechazado: {name}")
            });
            if a {
                self.show_code = Some((name, code, Instant::now()));
            }
        }
    }
}

// ---------------------------------------------------------------- instalación (Windows)

impl PhoneMicApp {
    fn install_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.label(RichText::new("Instalar PhoneMic").size(24.0).strong());
        ui.add_space(4.0);
        ui.label("Usa el micrófono de tu celular Android como micrófono del PC, por Wi-Fi o por cable USB.");
        ui.add_space(8.0);
        #[cfg(windows)]
        {
            use crate::win_install;
            let updating = win_install::is_installed();
            ui.label(format!("Se instala en {} (solo para tu usuario, sin permisos de administrador).", win_install::install_dir().display()));
            ui.add_space(4.0);
            ui.checkbox(&mut self.desktop_shortcut, "Crear acceso directo en el escritorio");
            ui.add_space(8.0);
            let label = if updating { "Actualizar y abrir" } else { "Instalar y abrir" };
            if ui.button(RichText::new(label).size(16.0).strong()).clicked() {
                match win_install::install(self.desktop_shortcut).and_then(|_| win_install::launch_installed()) {
                    Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => self.install_error = Some(format!("{e:#}")),
                }
            }
        }
        ui.add_space(4.0);
        if ui.button("Abrir sin instalar").clicked() {
            self.screen = Screen::Main;
            let ctx = ui.ctx().clone();
            self.start(&ctx);
        }
        if let Some(e) = &self.install_error {
            ui.add_space(6.0);
            ui.label(RichText::new(e).color(RED));
        }
        ui.add_space(12.0);
        ui.label(
            RichText::new("Además vas a necesitar VB-CABLE (gratis): PhoneMic te guía después de instalar.")
                .small()
                .color(GREY),
        );
    }

    fn uninstall_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.label(RichText::new("Desinstalar PhoneMic").size(24.0).strong());
        ui.add_space(8.0);
        if self.uninstalled {
            ui.label("PhoneMic se desinstaló. VB-CABLE se desinstala aparte, desde su propio instalador.");
            if ui.button("Cerrar").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        ui.checkbox(&mut self.remove_settings, "Borrar también los celulares emparejados y la configuración");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Desinstalar").strong()).clicked() {
                #[cfg(windows)]
                match crate::win_install::uninstall(self.remove_settings) {
                    Ok(()) => self.uninstalled = true,
                    Err(e) => self.install_error = Some(format!("{e:#}")),
                }
            }
            if ui.button("Cancelar").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
        if let Some(e) = &self.install_error {
            ui.label(RichText::new(e).color(RED));
        }
    }
}

// ---------------------------------------------------------------- piezas

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::group(ui.style())
        .inner_margin(12.0)
        .corner_radius(8.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

fn vu_meter(ui: &mut egui::Ui, db: f32) {
    let width = (ui.available_width() - 70.0).max(80.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 12.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    if frac > 0.0 {
        let mut filled = rect;
        filled.set_width(rect.width() * frac);
        let color = if db > -3.0 {
            RED
        } else if db > -12.0 {
            AMBER
        } else {
            GREEN
        };
        painter.rect_filled(filled, 3.0, color);
    }
}

fn qr_widget(ui: &mut egui::Ui, qr: &Qr, size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 6.0, Color32::WHITE);
    // Margen blanco de 2 módulos alrededor (el lector lo necesita).
    let quiet = 2.0;
    let module = size / (qr.width as f32 + 2.0 * quiet);
    let origin = rect.min + Vec2::splat(quiet * module);
    for (i, &dark) in qr.dark.iter().enumerate() {
        if dark {
            let (x, y) = ((i % qr.width) as f32, (i / qr.width) as f32);
            let min = origin + Vec2::new(x * module, y * module);
            // +0.5 px para que no queden rayas entre módulos.
            let r = egui::Rect::from_min_size(min, Vec2::splat(module + 0.5));
            painter.rect_filled(r, 0.0, Color32::BLACK);
        }
    }
    resp
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// "3 min", "2 h", "5 días".
fn ago(secs: u64) -> String {
    match secs {
        0..60 => "un momento".into(),
        60..3600 => format!("{} min", secs / 60),
        3600..86_400 => format!("{} h", secs / 3600),
        _ => {
            let d = secs / 86_400;
            if d == 1 { "1 día".into() } else { format!("{d} días") }
        }
    }
}

fn friendly_reason(reason: &str) -> String {
    let r = reason.to_lowercase();
    if r.contains("rejected") || r.contains("rechaz") {
        " (emparejamiento rechazado)".into()
    } else if r.contains("bye") || r.contains("userstopped") || r.contains("stopped") {
        String::new()
    } else if r.contains("timeout") || r.contains("tiempo") {
        " (se perdió la conexión)".into()
    } else if r.contains("replaced") {
        " (otro celular tomó su lugar)".into()
    } else {
        String::new()
    }
}

fn install_dir_hint() -> String {
    #[cfg(windows)]
    {
        crate::win_install::install_dir().display().to_string()
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

/// Ícono de la ventana (64×64 RGBA, generado desde `assets/phonemic.svg`).
pub fn window_icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../../assets/phonemic-64.rgba").to_vec(),
        width: 64,
        height: 64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_texts() {
        assert_eq!(ago(5), "un momento");
        assert_eq!(ago(150), "2 min");
        assert_eq!(ago(7200), "2 h");
        assert_eq!(ago(86_400), "1 día");
        assert_eq!(ago(3 * 86_400), "3 días");
    }

    #[test]
    fn icon_has_right_size() {
        assert_eq!(window_icon().rgba.len(), 64 * 64 * 4);
    }

    #[test]
    fn settings_roundtrip_with_defaults() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.gain_db, 0.0);
        let s: Settings = serde_json::from_str(r#"{"gain_db": 6.0}"#).unwrap();
        assert_eq!(s.gain_db, 6.0);
        assert_eq!(s.mute_hotkey, None, "un settings.json anterior sigue sirviendo");
    }
}
