//! Modern egui/eframe interface: clean layout, scrolling, real text fields
//! (Ctrl+V paste, selection, password masking) and a crisp QR code image.
use crate::app::{Command, Shared};
use crate::drive;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, RichText, Stroke, Vec2};
use std::sync::Arc;
use std::time::Duration;

// Same cool navy + sky-blue palette as the website (site/styles.css).
const BG: Color32 = Color32::from_rgb(5, 7, 12);
const SIDEBAR: Color32 = Color32::from_rgb(8, 11, 19);
const CARD: Color32 = Color32::from_rgb(14, 20, 33);
const CARD_HI: Color32 = Color32::from_rgb(20, 29, 47);
const HAIRLINE: Color32 = Color32::from_rgba_premultiplied(22, 28, 40, 30);
const TEXT: Color32 = Color32::from_rgb(238, 243, 251);
const MUTED: Color32 = Color32::from_rgb(150, 163, 184);
const DIM: Color32 = Color32::from_rgb(104, 118, 140);
const ACCENT: Color32 = Color32::from_rgb(141, 184, 255);
const ACCENT_HI: Color32 = Color32::from_rgb(207, 228, 255);
const ACCENT_TINT: Color32 = Color32::from_rgb(23, 42, 74);
const ACCENT_DEEP: Color32 = Color32::from_rgb(17, 30, 54);
const GREEN: Color32 = Color32::from_rgb(45, 212, 167);
const GREEN_TINT: Color32 = Color32::from_rgb(14, 46, 40);
const RED: Color32 = Color32::from_rgb(255, 122, 138);
const RED_TINT: Color32 = Color32::from_rgb(54, 20, 28);
const AMBER: Color32 = Color32::from_rgb(244, 198, 90);
const AMBER_TINT: Color32 = Color32::from_rgb(50, 40, 20);
const WELL: Color32 = Color32::from_rgb(9, 14, 23);

pub struct Opts {
    pub start_hidden: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Connect,
    Sync,
    Encryption,
    Settings,
    Activity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Logout,
    ForgetKey,
    DiscardCache,
}

struct Notice {
    text: String,
    error: bool,
}

pub fn run(shared: Arc<Shared>, opts: Opts) -> i32 {
    let tray = crate::tray::spawn(shared.clone());
    // When launched at Windows startup (--tray / --minimized), stay completely hidden
    // in the tray without creating any GUI window until the user asks to open it.
    if opts.start_hidden {
        loop {
            if tray.quit.load(std::sync::atomic::Ordering::SeqCst) {
                let mounted = shared.ui.lock().map(|u| u.mounted).unwrap_or(false);
                if mounted {
                    let letter = drive::current_letter(&shared);
                    drive::unmount(&shared, letter);
                }
                crate::tray::shutdown();
                return 0;
            }
            if tray.show.swap(false, std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    let icon = egui::IconData { rgba: crate::logo::render(64), width: 64, height: 64 };
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RustDrive")
            .with_inner_size([1060.0, 780.0])
            .with_min_inner_size([900.0, 640.0])
            .with_icon(icon)
            .with_visible(true),
        ..Default::default()
    };
    let res = eframe::run_native(
        "RustDrive",
        native,
        Box::new(move |cc| Ok(Box::new(App::new(cc, shared, tray, false)))),
    );
    if let Err(e) = res {
        eprintln!("UI error: {e}");
        return 1;
    }
    0
}

struct App {
    shared: Arc<Shared>,
    tray: crate::tray::Tray,
    page: Page,
    visible: bool,
    quitting: bool,
    // form fields
    api_id: String,
    api_hash: String,
    phone: String,
    code: String,
    password: String,
    enc_pw: String,
    // textures
    logo_tex: Option<egui::TextureHandle>,
    qr_tex: Option<egui::TextureHandle>,
    qr_link: String,
    // messages and dialogs
    notice: Option<Notice>,
    confirm: Option<Confirm>,
    // housekeeping
    startup_mount_done: bool,
    /// The upload mode changed while a copy was still uploading: remount as soon
    /// as busy_upload reaches 0.
    pending_mode_remount: bool,
    cache_used: u64,
    cache_used_at: std::time::Instant,
    mount_check_at: std::time::Instant,
    last_error: String,
    last_waiting_pw: bool,
    focus_2fa_pw: bool,
    chat_search: String,
    only_mine: bool,
    chats_requested: bool,
    notice_at: std::time::Instant,
    step1_h: f32,
    step2_h: f32,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, shared: Arc<Shared>, tray: crate::tray::Tray, hidden: bool) -> Self {
        setup_style(&cc.egui_ctx);
        let logo_tex = {
            let rgba = crate::logo::render(64);
            let img = egui::ColorImage::from_rgba_unmultiplied([64, 64], &rgba);
            Some(cc.egui_ctx.load_texture("logo", img, egui::TextureOptions::LINEAR))
        };
        let (api_id, api_hash) = {
            let cfg = shared.cfg.lock().unwrap();
            (cfg.api_id.map(|v| v.to_string()).unwrap_or_default(), cfg.api_hash.clone())
        };
        Self {
            shared,
            tray,
            page: Page::Connect,
            visible: !hidden,
            quitting: false,
            api_id,
            api_hash,
            phone: String::new(),
            code: String::new(),
            password: String::new(),
            enc_pw: String::new(),
            logo_tex,
            qr_tex: None,
            qr_link: String::new(),
            notice: None,
            confirm: None,
            startup_mount_done: false,
            pending_mode_remount: false,
            cache_used: 0,
            cache_used_at: std::time::Instant::now() - Duration::from_secs(10),
            mount_check_at: std::time::Instant::now(),
            last_error: String::new(),
            last_waiting_pw: false,
            focus_2fa_pw: false,
            chat_search: String::new(),
            only_mine: false,
            chats_requested: false,
            notice_at: std::time::Instant::now(),
            step1_h: 440.0,
            step2_h: 440.0,
        }
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.notice = Some(Notice { text: msg.into(), error: false });
        self.notice_at = std::time::Instant::now();
    }

    fn warn(&mut self, msg: impl Into<String>) {
        self.notice = Some(Notice { text: msg.into(), error: true });
        self.notice_at = std::time::Instant::now();
    }

    fn sync_qr(&mut self, ctx: &egui::Context) {
        let qr = self.shared.qr.lock().ok().and_then(|g| g.clone());
        let link = qr.as_ref().map(|q| q.link.clone()).unwrap_or_default();
        if link == self.qr_link {
            return;
        }
        self.qr_link = link;
        self.qr_tex = None;
        if let Some(q) = qr {
            if q.size > 0 && q.modules.len() == q.size * q.size {
                let quiet = 4usize;
                let side = q.size + quiet * 2;
                let mut rgba = vec![255u8; side * side * 4];
                for my in 0..q.size {
                    for mx in 0..q.size {
                        if q.modules[my * q.size + mx] {
                            let x = mx + quiet;
                            let y = my + quiet;
                            let i = (y * side + x) * 4;
                            rgba[i] = 0;
                            rgba[i + 1] = 0;
                            rgba[i + 2] = 0;
                        }
                    }
                }
                let img = egui::ColorImage::from_rgba_unmultiplied([side, side], &rgba);
                self.qr_tex = Some(ctx.load_texture("qr", img, egui::TextureOptions::NEAREST));
            }
        }
    }

    fn spawn_mount(&mut self) {
        if self.shared.is_mounting() {
            return;
        }
        let s = self.shared.clone();
        let letter = drive::current_letter(&s);
        s.mounting.store(true, std::sync::atomic::Ordering::SeqCst);
        std::thread::spawn(move || {
            let _ = drive::mount(&s, letter);
        });
    }

    /// Unmount and mount again on a worker thread (used when the upload mode changes).
    fn remount_async(&mut self) {
        if self.shared.is_mounting() {
            return;
        }
        let s = self.shared.clone();
        s.mounting.store(true, std::sync::atomic::Ordering::SeqCst);
        std::thread::spawn(move || {
            let l = drive::current_letter(&s);
            drive::unmount(&s, l);
            let _ = drive::mount(&s, l);
        });
    }

    fn save_api(&mut self) {
        let id_txt = self.api_id.trim().to_string();
        let hash = self.api_hash.trim().to_lowercase();
        let digits_ok = id_txt.len() >= 5 && id_txt.len() <= 12 && id_txt.chars().all(|c| c.is_ascii_digit());
        let hash_ok = hash.len() == 32 && hash.chars().all(|c| c.is_ascii_hexdigit());
        let api_id = id_txt.parse::<i64>().ok();
        if !digits_ok || !hash_ok || api_id.map(|v| v <= 0).unwrap_or(true) {
            self.warn("Enter a valid API ID (5 to 12 digits) and API Hash (32 hexadecimal characters) from my.telegram.org.");
            return;
        }
        self.api_hash = hash.clone();
        let _ = self.shared.cmd_tx.send(Command::SetApi { id: api_id.unwrap(), hash });
        self.shared.set_status("Connecting to Telegram...");
        self.shared.ui.lock().unwrap().error.clear();
        self.notice = None;
        self.info("API saved. Now press Sign in with QR, or send a login code to your phone.");
    }

    fn send_code(&mut self) {
        let phone = self.phone.trim().to_string();
        if phone.is_empty() {
            self.warn("Enter your phone number in international format, for example +213555123456.");
            return;
        }
        let _ = self.shared.cmd_tx.send(Command::SendCode { phone });
        self.notice = None;
    }

    fn submit_code(&mut self) {
        let code = self.code.trim().to_string();
        if code.is_empty() {
            self.warn("Type the login code from your Telegram app first.");
            return;
        }
        let _ = self.shared.cmd_tx.send(Command::SubmitCode { code });
        self.code.clear();
        self.notice = None;
    }

    fn submit_password(&mut self) {
        let pw = self.password.clone();
        if pw.is_empty() {
            self.warn("Type your Telegram two-step password first.");
            return;
        }
        let _ = self.shared.cmd_tx.send(Command::SubmitPassword { password: pw });
        self.password.clear();
        self.notice = None;
    }

    fn encrypt_action(&mut self) {
        let cifrar = self.shared.cfg.lock().unwrap().cifrar;
        let has_key = self.shared.key().is_some();
        if cifrar && has_key {
            self.info("Encryption is already active and unlocked on this PC. New uploads are encrypted with AES-256-CTR.");
            return;
        }
        let pw = self.enc_pw.clone();
        if !cifrar {
            if pw.chars().count() < 6 {
                self.warn("Choose an encryption password of at least 6 characters. Do not lose it: without it, encrypted files cannot be recovered.");
                return;
            }
            match self.shared.enable_encryption(&pw) {
                Ok(()) => {
                    self.enc_pw.clear();
                    self.info("Encryption enabled. New uploads are encrypted. Keep your password safe.");
                }
                Err(e) => self.warn(e),
            }
        } else {
            if pw.is_empty() {
                self.warn("Enter the encryption password of this drive, then press Unlock.");
                return;
            }
            match self.shared.unlock_encryption(&pw) {
                Ok(()) => {
                    self.enc_pw.clear();
                    self.info("Encryption key unlocked on this PC.");
                }
                Err(e) => self.warn(e),
            }
        }
    }

    fn handle_frame_commands(&mut self, ctx: &egui::Context) {
        if self.tray.show.swap(false, std::sync::atomic::Ordering::SeqCst) {
            if !self.visible {
                self.visible = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        if self.tray.quit.load(std::sync::atomic::Ordering::SeqCst) && !self.quitting {
            self.quitting = true;
            let mounted = self.shared.ui.lock().map(|u| u.mounted).unwrap_or(false);
            if mounted {
                let s = self.shared.clone();
                let l = drive::current_letter(&s);
                drive::unmount(&s, l);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.visible {
                self.visible = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
    }

    fn check_startup_mount(&mut self) {
        let (logged_in, mounted) = {
            let u = self.shared.ui.lock().unwrap();
            (u.logged_in, u.mounted)
        };
        let auto_mount = self.shared.cfg.lock().unwrap().auto_mount;
        if logged_in && !mounted && auto_mount && !self.startup_mount_done && !self.shared.is_mounting() {
            self.startup_mount_done = true;
            let letter = self
                .shared
                .cfg
                .lock()
                .unwrap()
                .letter
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase())
                .unwrap_or('T');
            if !crate::native::drive_exists(letter) || drive::is_stale_webdav(letter) {
                self.spawn_mount();
            }
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_frame_commands(ctx);
        self.sync_qr(ctx);
        self.check_startup_mount();
        if self.pending_mode_remount && !self.shared.is_mounting() {
            let (busy, mounted) = {
                let u = self.shared.ui.lock().unwrap();
                (u.busy_upload > 0, u.mounted)
            };
            if !busy {
                self.pending_mode_remount = false;
                if mounted {
                    let cache = self.shared.cfg.lock().unwrap().modo_envio == "cache";
                    self.shared.log(if cache {
                        "Upload finished. Mounting the drive again in disk cache mode..."
                    } else {
                        "Upload finished. Mounting the drive again in direct upload mode..."
                    });
                    self.remount_async();
                }
            }
        }
        if self.mount_check_at.elapsed() >= Duration::from_secs(2) {
            self.mount_check_at = std::time::Instant::now();
            let (mounted, mletter) = {
                let u = self.shared.ui.lock().unwrap();
                (u.mounted, u.mount_letter.clone())
            };
            if mounted && !self.shared.is_mounting() {
                if let Some(ch) = mletter.chars().next() {
                    if !crate::native::drive_exists(ch.to_ascii_uppercase()) {
                        let mut u = self.shared.ui.lock().unwrap();
                        u.mounted = false;
                        u.mount_mode.clear();
                        u.status = format!("Drive {ch}: disconnected");
                    }
                }
            }
        }
        {
            let u = self.shared.ui.lock().unwrap();
            let err = u.error.clone();
            let waiting_pw = u.waiting_password;
            let status = u.status.clone();
            drop(u);
            if err != self.last_error {
                self.last_error = err.clone();
                if !err.is_empty() {
                    self.notice = Some(Notice { text: err, error: true });
                }
            }
            if waiting_pw && !self.last_waiting_pw {
                self.focus_2fa_pw = true;
                self.notice = Some(Notice { text: status, error: false });
            }
            self.last_waiting_pw = waiting_pw;
        }
        if self.cache_used_at.elapsed() >= Duration::from_secs(3) {
            self.cache_used_at = std::time::Instant::now();
            self.cache_used = dir_size(&self.shared.dir.join("cache"));
        }
        if let Some(n) = &self.notice {
            if !n.error && !self.last_waiting_pw && self.notice_at.elapsed() >= Duration::from_secs(6) {
                self.notice = None;
            }
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw_sidebar(ui);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(24, 18)))
            .show(ui, |ui| {
                // Soft ambient blue glow behind the content.
                let view = ui.max_rect();
                let p = ui.painter();
                let c1 = egui::pos2(view.right() - 90.0, view.top() - 30.0);
                for i in (0..7).rev() {
                    p.circle_filled(c1, 110.0 + i as f32 * 62.0, Color32::from_rgba_unmultiplied(70, 120, 220, 4));
                }
                let c2 = egui::pos2(view.left() + 120.0, view.bottom() + 40.0);
                for i in (0..5).rev() {
                    p.circle_filled(c2, 120.0 + i as f32 * 70.0, Color32::from_rgba_unmultiplied(40, 160, 155, 3));
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    match self.page {
                        Page::Connect => self.page_connect(ui),
                        Page::Sync => self.page_sync(ui),
                        Page::Encryption => self.page_encryption(ui),
                        Page::Settings => self.page_settings(ui),
                        Page::Activity => self.page_activity(ui),
                    }
                });
            });
        let ctx = ui.ctx().clone();
        self.draw_notice(&ctx);
        self.draw_confirm(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        crate::tray::shutdown();
    }
}

// ---------- style ----------
fn setup_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = CARD;
    visuals.window_stroke = Stroke::new(1.0, HAIRLINE);
    visuals.window_corner_radius = egui::CornerRadius::same(18);
    visuals.extreme_bg_color = WELL;
    visuals.faint_bg_color = CARD;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, BG);
    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, HAIRLINE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(10);
    visuals.widgets.inactive.bg_fill = CARD_HI;
    visuals.widgets.inactive.weak_bg_fill = WELL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, HAIRLINE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(10);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(28, 40, 62);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(15, 22, 36);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(141, 184, 255, 110));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(10);
    visuals.widgets.active.bg_fill = ACCENT_TINT;
    visuals.widgets.active.weak_bg_fill = ACCENT_TINT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(10);
    visuals.widgets.open.bg_fill = CARD_HI;
    visuals.widgets.open.weak_bg_fill = WELL;
    visuals.widgets.open.corner_radius = egui::CornerRadius::same(10);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(18.0, 9.0);
        style.spacing.interact_size.y = 34.0;
        style.spacing.scroll = {
            let mut s = egui::style::ScrollStyle::solid();
            s.bar_width = 6.0;
            s.bar_inner_margin = 4.0;
            s.bar_outer_margin = 2.0;
            s.handle_min_length = 24.0;
            s.foreground_color = false;
            s
        };
        style.animation_time = 0.18;
        style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.0));
        style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.0));
        style.text_styles.insert(egui::TextStyle::Heading, FontId::proportional(22.0));
        style.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.0));
        style.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(12.5));
    });
}

// ---------- small helpers ----------
/// Nested "double-bezel" card: a soft outer shell with a hairline, and an inner
/// core that carries the content.
fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let w = (ui.available_width() - 42.0).max(100.0);
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, HAIRLINE))
        .corner_radius(egui::CornerRadius::same(16))
        .inner_margin(egui::Margin::symmetric(20, 18))
        .show(ui, |ui| {
            ui.set_min_width(w);
            ui.set_max_width(w);
            add(ui)
        })
        .inner
}

fn card_header(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    ui.label(RichText::new(title).size(15.5).strong().color(TEXT));
    ui.label(RichText::new(subtitle).size(12.5).color(MUTED));
    ui.add_space(10.0);
}

fn chip(ui: &mut egui::Ui, text: &str, col: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 60)))
        .corner_radius(egui::CornerRadius::same(14))
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).color(col));
        });
}

/// Small line icons for the sidebar. Cheap to draw every frame.
fn draw_nav_icon(p: &egui::Painter, page: Page, c: egui::Pos2, col: Color32) {
    let s = Stroke::new(1.6, col);
    match page {
        Page::Connect => {
            let r = egui::Rect::from_center_size(c, Vec2::new(15.0, 11.0));
            p.rect_stroke(r, egui::CornerRadius::same(3), s, egui::StrokeKind::Middle);
            p.circle_filled(c, 1.8, col);
        }
        Page::Sync => {
            p.circle_stroke(c, 6.5, Stroke::new(1.5, col));
            p.line_segment([egui::pos2(c.x + 5.0, c.y - 1.5), egui::pos2(c.x + 8.5, c.y - 3.5)], s);
            p.line_segment([egui::pos2(c.x - 5.0, c.y + 1.5), egui::pos2(c.x - 8.5, c.y + 3.5)], s);
        }
        Page::Encryption => {
            let body = egui::Rect::from_center_size(egui::pos2(c.x, c.y + 2.5), Vec2::new(14.0, 10.0));
            p.rect_stroke(body, egui::CornerRadius::same(2), s, egui::StrokeKind::Middle);
            p.circle_stroke(egui::pos2(c.x, c.y - 4.0), 4.0, Stroke::new(1.5, col));
        }
        Page::Settings => {
            for (i, dy) in [-5.0f32, 0.0, 5.0].iter().enumerate() {
                let y = c.y + dy;
                p.line_segment([egui::pos2(c.x - 7.0, y), egui::pos2(c.x + 7.0, y)], Stroke::new(1.5, col));
                let kx = c.x + if i == 1 { 3.5 } else { -2.5 };
                p.circle_filled(egui::pos2(kx, y), 2.0, col);
            }
        }
        Page::Activity => {
            let pts = vec![
                egui::pos2(c.x - 8.0, c.y),
                egui::pos2(c.x - 4.0, c.y),
                egui::pos2(c.x - 1.5, c.y - 6.0),
                egui::pos2(c.x + 1.5, c.y + 6.0),
                egui::pos2(c.x + 4.0, c.y),
                egui::pos2(c.x + 8.0, c.y),
            ];
            p.add(egui::Shape::line(pts, Stroke::new(1.6, col)));
        }
    }
}

fn pill_button(ui: &mut egui::Ui, enabled: bool, text: &str, primary_style: bool) -> egui::Response {
    let (fill, stroke, text_col) = if primary_style {
        (
            ACCENT,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(235, 244, 255, 90)),
            BG,
        )
    } else {
        (
            CARD_HI,
            Stroke::new(1.0, Color32::from_white_alpha(22)),
            TEXT,
        )
    };
    let rich = if primary_style {
        RichText::new(text).strong().color(text_col)
    } else {
        RichText::new(text).color(text_col)
    };
    let btn = egui::Button::new(rich)
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(19))
        .min_size(Vec2::new(0.0, 38.0));
    if enabled {
        ui.add(btn)
    } else {
        ui.add_enabled(false, btn)
    }
}

fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    pill_button(ui, true, text, true)
}

fn primary_enabled(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    pill_button(ui, enabled, text, true)
}

fn secondary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    pill_button(ui, true, text, false)
}

fn secondary_enabled(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    pill_button(ui, enabled, text, false)
}

fn field(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    password: bool,
    mono: bool,
) -> egui::Response {
    ui.label(RichText::new(label).size(12.0).color(MUTED));
    let mut te = egui::TextEdit::singleline(value)
        .hint_text(hint)
        .desired_width(f32::INFINITY)
        .margin(egui::Margin::symmetric(12, 10));
    if password {
        te = te.password(true);
    }
    if mono {
        te = te.font(egui::TextStyle::Monospace);
    }
    ui.add(te)
}

fn fmt_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

fn fmt_gb(gb: f64) -> String {
    if gb <= 0.0 {
        "Off".to_string()
    } else if (gb.fract()).abs() < 0.001 {
        format!("{gb:.0} GB")
    } else {
        format!("{gb:.1} GB")
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn dir_size(dir: &std::path::Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if let Ok(md) = e.metadata() {
                if md.is_file() {
                    total += md.len();
                }
            }
        }
    }
    total
}

fn heading(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    ui.label(RichText::new(title).size(28.0).strong().color(TEXT));
    ui.label(RichText::new(subtitle).size(13.5).color(MUTED));
    ui.add_space(16.0);
}

// ---------- pages ----------
impl App {
    fn draw_sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(214.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(SIDEBAR).inner_margin(egui::Margin::symmetric(14, 18)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.logo_tex {
                        ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(tex.id(), Vec2::new(34.0, 34.0))));
                    }
                    ui.add_space(2.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("RustDrive").strong().size(15.0).color(TEXT));
                        ui.label(RichText::new("Telegram Drive").size(11.0).color(MUTED));
                    });
                });
                ui.add_space(22.0);
                let items: [(Page, &str); 5] = [
                    (Page::Connect, "Connect"),
                    (Page::Sync, "Sync"),
                    (Page::Encryption, "Encryption"),
                    (Page::Settings, "Settings"),
                    (Page::Activity, "Activity"),
                ];
                for (i, (page, label)) in items.iter().enumerate() {
                    let selected = self.page == *page;
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), egui::Sense::click());
                    let t = ui.ctx().animate_bool_with_time(egui::Id::unique(("nav", i)), selected, 0.18);
                    let h = ui.ctx().animate_bool_with_time(egui::Id::unique(("navh", i)), resp.hovered(), 0.14);
                    let fill = mix(mix(Color32::TRANSPARENT, Color32::from_rgb(15, 23, 39), h), ACCENT_DEEP, t);
                    if fill != Color32::TRANSPARENT {
                        ui.painter().rect_filled(rect, egui::CornerRadius::same(10), fill);
                    }
                    if t > 0.01 {
                        ui.painter().rect_stroke(
                            rect,
                            egui::CornerRadius::same(10),
                            Stroke::new(1.0, Color32::from_rgba_unmultiplied(141, 184, 255, (t * 80.0) as u8)),
                            egui::StrokeKind::Inside,
                        );
                        let bar = egui::Rect::from_center_size(egui::pos2(rect.left() + 4.0, rect.center().y), Vec2::new(3.0, 16.0));
                        ui.painter().rect_filled(bar, egui::CornerRadius::same(2), Color32::from_rgba_unmultiplied(141, 184, 255, (t * 255.0) as u8));
                    }
                    let col = mix(mix(MUTED, TEXT, h), ACCENT_HI, t);
                    draw_nav_icon(ui.painter(), *page, rect.left_center() + Vec2::new(24.0, 0.0), col);
                    ui.painter().text(
                        rect.left_center() + Vec2::new(42.0, 0.0),
                        Align2::LEFT_CENTER,
                        *label,
                        FontId::proportional(14.0),
                        col,
                    );
                    if resp.clicked() {
                        self.page = *page;
                    }
                }
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.label(RichText::new(format!("v{}  ·  light and local", env!("CARGO_PKG_VERSION"))).size(11.0).color(DIM));
                    ui.add_space(8.0);
                    let (logged_in, account, status, error) = {
                        let u = self.shared.ui.lock().unwrap();
                        (u.logged_in, u.account.clone(), u.status.clone(), u.error.clone())
                    };
                    let (line, col) = if !logged_in && !error.is_empty() {
                        (error, RED)
                    } else {
                        (status, MUTED)
                    };
                    ui.label(RichText::new(short(&line, 28)).size(11.5).color(col));
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(8.0, 8.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.0, if logged_in { GREEN } else { AMBER });
                        let who = if logged_in { account } else { "Not signed in".to_string() };
                        ui.label(RichText::new(short(&who, 24)).size(12.5).strong().color(TEXT));
                    });
                });
            });
    }

    fn draw_notice(&mut self, ctx: &egui::Context) {
        let Some((text, error)) = self.notice.as_ref().map(|n| (n.text.clone(), n.error)) else { return };
        let accent = if error { RED } else { GREEN };
        egui::Area::new(egui::Id::unique("notice"))
            .anchor(Align2::RIGHT_BOTTOM, [-22.0, -22.0])
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(CARD_HI)
                    .stroke(Stroke::new(1.0, HAIRLINE))
                    .corner_radius(egui::CornerRadius::same(14))
                    .inner_margin(egui::Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_max_width(440.0);
                        ui.horizontal(|ui| {
                            let (bar, _) = ui.allocate_exact_size(Vec2::new(4.0, 18.0), egui::Sense::hover());
                            ui.painter().rect_filled(bar, egui::CornerRadius::same(2), accent);
                            ui.add_space(2.0);
                            ui.label(RichText::new(&text).size(13.0).color(TEXT));
                            if ui.add(egui::Button::new(RichText::new("Close").size(11.5).color(MUTED)).frame(false)).clicked() {
                                self.notice = None;
                            }
                        });
                    });
            });
    }

    fn draw_confirm(&mut self, ctx: &egui::Context) {
        let Some(kind) = self.confirm else { return };
        let mut close = false;
        let mut do_it = false;
        let (title, body, action) = match kind {
            Confirm::Logout => (
                "Sign out",
                "Sign out and erase the Telegram session stored on this PC?",
                "Sign out",
            ),
            Confirm::ForgetKey => (
                "Forget encryption key",
                "Remove the encryption key from this PC? Encrypted files cannot be read until you enter the password again.",
                "Forget key",
            ),
            Confirm::DiscardCache => (
                "Remove cached files",
                "Remove the files kept in the cache folder that are not in Telegram yet? They cannot be restored from the cache.",
                "Remove",
            ),
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new(body).color(TEXT));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if primary(ui, action).clicked() {
                        do_it = true;
                        close = true;
                    }
                    if secondary(ui, "Cancel").clicked() {
                        close = true;
                    }
                });
            });
        if do_it {
            match kind {
                Confirm::Logout => {
                    let _ = self.shared.cmd_tx.send(Command::Logout);
                }
                Confirm::ForgetKey => {
                    self.shared.forget_key();
                }
                Confirm::DiscardCache => {
                    let res = drive::discard_pending_cache(&self.shared);
                    if let Err(e) = res {
                        self.warn(e);
                    }
                }
            }
        }
        if close {
            self.confirm = None;
        }
    }

    fn page_connect(&mut self, ui: &mut egui::Ui) {
        let (logged_in, waiting_code, waiting_password, _qr_active, status, error, account, mounted, mletter, mmode, busy_upload) = {
            let u = self.shared.ui.lock().unwrap();
            (
                u.logged_in,
                u.waiting_code,
                u.waiting_password,
                u.qr_active,
                u.status.clone(),
                u.error.clone(),
                u.account.clone(),
                u.mounted,
                u.mount_letter.clone(),
                u.mount_mode.clone(),
                u.busy_upload,
            )
        };
        let (cifrar, letter, auto_mount, folder_channels) = {
            let cfg = self.shared.cfg.lock().unwrap();
            (cfg.cifrar, cfg.letter.clone(), cfg.auto_mount, cfg.folder_channels)
        };
        let key_ok = self.shared.key().is_some();
        let port = self.shared.port();
        heading(
            ui,
            "Connect",
            if logged_in { "You are signed in. Your drive is ready." } else { "Two steps: add your API keys, then sign in." },
        );

        // ---- status hero ----
        let bad = !error.is_empty();
        let healthy = logged_in && !bad && (!cifrar || key_ok);
        let (dcol, dtint) = if bad {
            (RED, RED_TINT)
        } else if healthy {
            (GREEN, GREEN_TINT)
        } else if logged_in {
            (AMBER, AMBER_TINT)
        } else {
            (ACCENT, ACCENT_TINT)
        };
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let lch = letter.chars().next().map(|c| c.to_ascii_uppercase()).unwrap_or('T');
                let (badge, _) = ui.allocate_exact_size(Vec2::new(52.0, 46.0), egui::Sense::hover());
                ui.painter().rect_filled(badge, egui::CornerRadius::same(12), dtint);
                ui.painter().rect_stroke(
                    badge,
                    egui::CornerRadius::same(12),
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(dcol.r(), dcol.g(), dcol.b(), 70)),
                    egui::StrokeKind::Inside,
                );
                ui.painter().text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    format!("{lch}:"),
                    FontId::proportional(19.0),
                    if logged_in { dcol } else { MUTED },
                );
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    let who = if logged_in { account.clone() } else { "Not signed in".to_string() };
                    ui.label(RichText::new(short(&who, 52)).size(19.0).strong().color(TEXT));
                    if bad {
                        ui.label(RichText::new(short(&error, 90)).size(12.5).color(RED));
                    } else if logged_in {
                        let st = if mounted {
                            format!("Connected to Telegram · Mounted on {mletter}:")
                        } else {
                            format!("Connected to Telegram · {}", short(&status, 50))
                        };
                        ui.label(RichText::new(st).size(12.5).color(MUTED));
                    } else {
                        ui.label(RichText::new("Add your Telegram API keys and sign in below.").size(12.5).color(MUTED));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (enc_txt, enc_col, enc_bg) = if !cifrar {
                        ("Encryption off", MUTED, CARD_HI)
                    } else if key_ok {
                        ("Encryption on", GREEN, GREEN_TINT)
                    } else {
                        ("Encryption locked", AMBER, AMBER_TINT)
                    };
                    chip(ui, enc_txt, enc_col, enc_bg);
                });
            });
            if logged_in {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let (files, folders, bytes) = self.shared.stats();
                    for (val, label) in [
                        (thousands(files), "files"),
                        (thousands(folders), "folders"),
                        (fmt_bytes(bytes), "used"),
                    ] {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(val).size(17.0).strong().color(TEXT));
                            ui.label(RichText::new(label).size(11.0).color(DIM));
                        });
                        ui.add_space(22.0);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let ch = self.shared.cfg.lock().unwrap().channel.as_ref().map(|c| c.title.clone()).unwrap_or_default();
                        if !ch.is_empty() {
                            let mode_txt = if folder_channels { "one channel per folder" } else { "single channel" };
                            ui.label(RichText::new(format!("Telegram channel · {ch} ({mode_txt})")).size(11.5).color(DIM));
                        }
                    });
                });
            }
        });
        ui.add_space(10.0);

        let is_mounting = self.shared.is_mounting();
        if logged_in {
            card(ui, |ui| {
                card_header(ui, "Drive", "Your Telegram channel as a local disk");
                let url = if port > 0 { format!("http://127.0.0.1:{port}/") } else { "starting server...".into() };
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 38.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if secondary_enabled(ui, port > 0, "Open server").clicked() {
                            drive::open_path(&url);
                        }
                        egui::Frame::new()
                            .fill(WELL)
                            .stroke(Stroke::new(1.0, HAIRLINE))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width().max(80.0));
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new(&url).monospace().size(12.0).color(ACCENT_HI))
                                            .truncate(),
                                    );
                                });
                            });
                    },
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if mounted {
                        if primary(ui, "Open drive").clicked() {
                            let l = drive::current_letter(&self.shared);
                            drive::open_path(&format!("{l}:\\"));
                        }
                        if secondary(ui, &format!("Unmount {mletter}:")).clicked() {
                            let s = self.shared.clone();
                            let l = drive::current_letter(&s);
                            std::thread::spawn(move || drive::unmount(&s, l));
                        }
                    } else if primary_enabled(ui, port > 0 && !is_mounting, if is_mounting { "Mounting..." } else { "Mount drive" }).clicked() {
                        self.spawn_mount();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut am = auto_mount;
                        if ui.checkbox(&mut am, RichText::new("Mount at launch").size(12.5).color(MUTED)).changed() {
                            self.shared.cfg.lock().unwrap().auto_mount = am;
                            self.shared.save_cfg();
                            self.shared.log(if am { "Mount at launch enabled." } else { "Mount at launch disabled." });
                        }
                    });
                });
                ui.add_space(4.0);
                let info = if mounted {
                    let m = if mmode.is_empty() { "Mounted".to_string() } else { mmode.clone() };
                    format!("Mounted at {mletter}: · {m} · right-click the tray icon for more")
                } else if logged_in && port > 0 {
                    if self.shared.cfg.lock().unwrap().modo_envio == "cache" {
                        "Ready. Disk cache mode: rclone + WinFsp give a real local disk with 1 PB free.".to_string()
                    } else {
                        "Ready. Direct upload mode: WinFsp local disk; copies stream to Telegram and wait for the upload.".to_string()
                    }
                } else if !logged_in {
                    "Sign in to Telegram before mounting".to_string()
                } else {
                    "Local server is starting...".to_string()
                };
                ui.label(RichText::new(info).size(11.5).color(DIM));
                if busy_upload > 0 {
                    ui.add_space(4.0);
                    let msg = if mmode.contains("disk cache") {
                        "Uploading to Telegram in the background... keep the app open and the drive mounted until it finishes."
                    } else {
                        "Sending to Telegram... keep the app open and the drive mounted until it finishes."
                    };
                    ui.label(RichText::new(msg).size(11.5).color(AMBER));
                }
                if mounted && !mmode.contains("disk cache") {
                    let cache = self.shared.dir.join("cache").join("rclone");
                    let (pn, pb) = drive::pending_cache_info(&cache);
                    if pn > 0 {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "The cache folder still holds {pn} file(s) ({} MB) that are not in Telegram yet. Open Settings to send or remove them.",
                                pb / (1024 * 1024)
                            ))
                            .size(11.5)
                            .color(AMBER),
                        );
                    }
                }
            });
            ui.add_space(10.0);
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    let initial = account.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "T".into());
                    let (av, _) = ui.allocate_exact_size(Vec2::new(40.0, 40.0), egui::Sense::hover());
                    ui.painter().circle_filled(av.center(), 20.0, ACCENT_TINT);
                    ui.painter().circle_stroke(av.center(), 20.0, Stroke::new(1.0, Color32::from_rgba_unmultiplied(141, 184, 255, 90)));
                    ui.painter().text(av.center(), Align2::CENTER_CENTER, initial, FontId::proportional(16.0), ACCENT_HI);
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(short(&account, 40)).size(15.0).strong().color(TEXT));
                        ui.horizontal(|ui| {
                            let (dot, _) = ui.allocate_exact_size(Vec2::new(9.0, 9.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot.center(), 3.5, GREEN);
                            ui.label(RichText::new("Connected").size(12.0).color(GREEN));
                            ui.label(RichText::new("· Logging out erases the session file on this PC.").size(11.5).color(DIM));
                        });
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if secondary(ui, "Log out").clicked() {
                            self.confirm = Some(Confirm::Logout);
                        }
                    });
                });
            });
            ui.add_space(10.0);
            card(ui, |ui| {
                egui::CollapsingHeader::new(RichText::new("Telegram API keys").size(13.5).strong().color(TEXT))
                    .default_open(self.api_id.is_empty())
                    .show(ui, |ui| {
                        field(ui, "API ID", &mut self.api_id, "1234567", false, true);
                        field(ui, "API Hash", &mut self.api_hash, "0123456789abcdef0123456789abcdef", false, true);
                        ui.add_space(2.0);
                        if secondary(ui, "Save API keys").clicked() {
                            self.save_api();
                        }
                        ui.label(RichText::new("Keys from my.telegram.org. Changing them signs you out.").size(11.5).color(DIM));
                    });
            });
        } else {
            let mut h1 = self.step1_h;
            let mut h2 = self.step2_h;
            let target_h = h1.max(h2).max(440.0);
            ui.columns(2, |cols| {
            let ui = &mut cols[0];
            card(ui, |ui| {
                ui.set_min_height(target_h);
                h1 = ui.vertical(|ui| {
                card_header(ui, "Step 1 · Telegram API keys", "Free keys from my.telegram.org");
                field(ui, "API ID", &mut self.api_id, "1234567", false, true);
                field(ui, "API Hash", &mut self.api_hash, "0123456789abcdef0123456789abcdef", false, true);
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    if primary(ui, "Save + Connect").clicked() {
                        self.save_api();
                    }
                });
                ui.add_space(2.0);
                egui::CollapsingHeader::new(RichText::new("How to get API ID and API Hash").size(13.0).color(ACCENT_HI))
                    .default_open(self.api_id.is_empty())
                    .show(ui, |ui| {
                        let steps = [
                            "1. Open my.telegram.org in your browser (Chrome, Edge, Firefox).",
                            "2. Type your phone number with country code (for example +213 555 00 00 00), then click Next.",
                            "3. Telegram sends a login code to your Telegram app. Type it on the web page, then click Sign In.",
                            "4. Click API development tools.",
                            "5. Fill App title (any name, for example RustDrive) and Short name (for example rustdrive).",
                            "6. Platform: Other. Description: any short text. Leave URL empty.",
                            "7. Click Create application.",
                            "8. Copy App api_id into API ID and App api_hash into API Hash. Then click Save + Connect.",
                        ];
                        for s in steps {
                            ui.label(RichText::new(s).size(12.0).color(MUTED));
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if secondary(ui, "Open my.telegram.org").clicked() {
                                drive::open_path("https://my.telegram.org");
                            }
                        });
                        ui.label(
                            RichText::new("These keys belong to your Telegram account. Never share your API Hash.")
                                .size(11.5)
                                .color(DIM),
                        );
                    });
                }).response.rect.height();
            });

            // RIGHT: sign in
            let ui = &mut cols[1];
            card(ui, |ui| {
                ui.set_min_height(target_h);
                h2 = ui.vertical(|ui| {
                card_header(ui, "Step 2 · Sign in", "Scan the QR code or use your phone number");

                if waiting_password {
                    egui::Frame::new()
                        .fill(AMBER_TINT)
                        .stroke(Stroke::new(1.0, AMBER))
                        .corner_radius(egui::CornerRadius::same(12))
                        .inner_margin(egui::Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                chip(ui, "2FA Required", AMBER, CARD);
                                ui.label(RichText::new("Verification accepted").size(12.5).strong().color(TEXT));
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Your Telegram account has two-step verification enabled. Enter your cloud password below to finish signing in.")
                                    .size(12.0)
                                    .color(TEXT),
                            );
                            if !status.is_empty() {
                                ui.label(RichText::new(&status).size(11.5).color(AMBER));
                            }
                            ui.add_space(6.0);
                            let r_pw = field(ui, "Two-step password", &mut self.password, "Enter your Telegram 2FA password", true, false);
                            if self.focus_2fa_pw {
                                r_pw.request_focus();
                                self.focus_2fa_pw = false;
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if primary(ui, "Unlock & Sign In").clicked()
                                    || (r_pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                {
                                    self.submit_password();
                                }
                                if secondary(ui, "Cancel").clicked() {
                                    let _ = self.shared.cmd_tx.send(Command::CancelQr);
                                    self.password.clear();
                                    self.notice = None;
                                }
                            });
                        });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Your two-step password is sent directly to Telegram and never stored.")
                            .size(11.5)
                            .color(DIM),
                    );
                } else {
                    // QR image
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(148.0, 148.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, egui::CornerRadius::same(12), WELL);
                        ui.painter().rect_stroke(rect, egui::CornerRadius::same(12), Stroke::new(1.0, HAIRLINE), egui::StrokeKind::Inside);
                        if let Some(tex) = &self.qr_tex {
                            let r = rect.shrink(8.0);
                            ui.painter().image(
                                tex.id(),
                                r,
                                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else {
                            ui.painter().text(
                                rect.center() - Vec2::new(0.0, 10.0),
                                Align2::CENTER_CENTER,
                                "QR code",
                                FontId::proportional(13.0),
                                MUTED,
                            );
                            ui.painter().text(
                                rect.center() + Vec2::new(0.0, 10.0),
                                Align2::CENTER_CENTER,
                                "appears here",
                                FontId::proportional(11.5),
                                DIM,
                            );
                        }
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            let hint = {
                                let ui = self.shared.ui.lock().unwrap();
                                if ui.qr_hint.is_empty() {
                                    "Telegram > Settings > Devices > Link Desktop Device".to_string()
                                } else {
                                    ui.qr_hint.clone()
                                }
                            };
                            let logged_in = self.shared.ui.lock().unwrap().logged_in;
                            let qr_active = self.shared.ui.lock().unwrap().qr_active;
                            ui.label(RichText::new(&hint).size(11.5).color(MUTED));
                            ui.add_space(6.0);
                            if logged_in {
                                if secondary(ui, "Log out").clicked() {
                                    self.confirm = Some(Confirm::Logout);
                                }
                            } else if qr_active {
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new().size(14.0));
                                    ui.label(RichText::new("Waiting for scan...").size(12.0).color(MUTED));
                                });
                                if secondary(ui, "Cancel QR").clicked() {
                                    let _ = self.shared.cmd_tx.send(Command::CancelQr);
                                    *self.shared.qr.lock().unwrap() = None;
                                    self.qr_tex = None;
                                    self.qr_link.clear();
                                }
                            } else if primary(ui, "Sign in with QR").clicked() {
                                let _ = self.shared.cmd_tx.send(Command::StartQr);
                                self.shared.set_status("Requesting a QR login code...");
                                self.notice = None;
                            }
                        });
                    });

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(2.0);

                    // phone flow
                    ui.label(RichText::new("Or use your phone number").size(12.5).color(MUTED));
                    let r_phone = field(ui, "Phone", &mut self.phone, "+213 558 59 11 86", false, false);
                    ui.label(
                        RichText::new("Include the country code. Do not put 0 after it. Example: +213 558 59 11 86.")
                            .size(11.5)
                            .color(DIM),
                    );
                    if primary_enabled(ui, !logged_in, "Send login code").clicked()
                        || (r_phone.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        self.send_code();
                    }
                    ui.add_space(4.0);
                    let r_code = field(ui, "Login code", &mut self.code, "12345", false, false);
                    if secondary_enabled(ui, waiting_code || !logged_in, "Submit code").clicked()
                        || (r_code.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        self.submit_code();
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("If 2FA is enabled, you will be asked for your password automatically after scanning or submitting the code.")
                            .size(11.5)
                            .color(DIM),
                    );
                }
                }).response.rect.height();
            });
            });
            self.step1_h = h1;
            self.step2_h = h2;
        }
    }

    fn page_sync(&mut self, ui: &mut egui::Ui) {
        let shared = self.shared.clone();
        heading(
            ui,
            "Sync",
            "Brings into the drive the files you already have on Telegram, organized into folders. Nothing is re-uploaded.",
        );
        let (logged_in, running, status, chats_loaded) = {
            let u = shared.ui.lock().unwrap();
            (u.logged_in, u.sync_running, u.sync_status.clone(), u.chats_loaded)
        };
        let (mut sync_auto, mut interval) = {
            let c = shared.cfg.lock().unwrap();
            (c.sync_auto, c.sync_interval_min.max(1))
        };
        let selected_saved = {
            let idx = shared.index.lock().unwrap();
            idx.meta
                .get("sync")
                .and_then(|v| v.get("chats"))
                .and_then(|v| v.as_object())
                .map(|m| m.values().filter(|v| v.get("on").and_then(|b| b.as_bool()).unwrap_or(false)).count())
                .unwrap_or(0)
        };
        // Load the chat list the first time the page is shown while signed in.
        if logged_in && !chats_loaded && !self.chats_requested {
            self.chats_requested = true;
            let _ = shared.cmd_tx.send(Command::ListChats);
            shared.ui.lock().unwrap().sync_status = "Loading chats...".into();
        }
        if !logged_in {
            self.chats_requested = false;
        }

        // ---- how it looks ----
        card(ui, |ui| {
            card_header(ui, "How it looks in the drive", "Telegram folder with your existing files");
            egui::Frame::new()
                .fill(WELL)
                .stroke(Stroke::new(1.0, HAIRLINE))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().max(80.0));
                    ui.add(egui::Label::new(RichText::new("RustDrive\\Telegram\\Chat name\\Photos · Videos · Music · Documents · Programs · Archives · Other").monospace().color(ACCENT_HI)).truncate());
                });
            ui.add_space(4.0);
            ui.label(
                RichText::new("Deleting a file from that folder only removes it from the drive: the original message stays on Telegram. Stickers, GIFs, voice notes and round videos are left out.")
                    .size(12.0)
                    .color(MUTED),
            );
            ui.add_space(4.0);
            let (line, col) = if !logged_in {
                ("Sign in to Telegram first.".to_string(), AMBER)
            } else if running {
                (if status.is_empty() { "Syncing...".to_string() } else { status.clone() }, ACCENT_HI)
            } else if selected_saved == 0 {
                ("Not synced yet. Select the chats below and click Sync now.".to_string(), AMBER)
            } else if status.is_empty() {
                (format!("Ready to sync {selected_saved} selected chat(s)."), GREEN)
            } else {
                (status.clone(), MUTED)
            };
            ui.horizontal(|ui| {
                if running {
                    ui.add(egui::Spinner::new().size(13.0));
                }
                ui.label(RichText::new(line).size(12.5).color(col));
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if primary_enabled(ui, logged_in && !running, "Sync now").clicked() {
                    shared.ui.lock().unwrap().sync_running = true;
                    let _ = shared.cmd_tx.send(Command::SyncNow);
                }
                if secondary_enabled(ui, logged_in && !running, "Reload chats").clicked() {
                    self.chats_requested = true;
                    let _ = shared.cmd_tx.send(Command::ListChats);
                    shared.ui.lock().unwrap().sync_status = "Loading chats...".into();
                }
            });
        });
        ui.add_space(10.0);

        // ---- schedule ----
        card(ui, |ui| {
            card_header(ui, "Schedule", "Automatic sync in the background");
            ui.checkbox(&mut sync_auto, RichText::new("Sync automatically").strong().color(TEXT));
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("When").size(12.0).color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("sync_interval")
                        .selected_text(format!("Every {interval} minutes"))
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for m in [5u32, 15, 30, 60, 180, 720] {
                                ui.selectable_value(&mut interval, m, format!("Every {m} minutes"));
                            }
                        });
                });
            });
            ui.add_space(2.0);
            if secondary(ui, "Save schedule").clicked() {
                {
                    let mut c = shared.cfg.lock().unwrap();
                    c.sync_auto = sync_auto;
                    c.sync_interval_min = interval;
                }
                shared.save_cfg();
                shared.log(format!(
                    "Sync schedule saved: {} every {interval} minutes.",
                    if sync_auto { "automatic" } else { "off" }
                ));
                shared.ui.lock().unwrap().sync_status = "Schedule saved.".into();
            }
            if sync_auto && selected_saved == 0 {
                ui.label(RichText::new("Select at least one chat for automatic sync to work.").size(11.5).color(DIM));
            }
        });
        ui.add_space(10.0);

        // ---- folders = private channels ----
        let folders: Vec<(String, String, String, bool, usize)> = {
            let idx = shared.index.lock().unwrap();
            let map = idx
                .meta
                .get("pastas")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            let mut list: Vec<(String, String, String, bool, usize)> = map
                .iter()
                .map(|(k, e)| {
                    let path = e.get("path").and_then(|p| p.as_str()).unwrap_or(k).to_string();
                    let title = e.get("title").and_then(|p| p.as_str()).unwrap_or("").to_string();
                    let off = e.get("off").and_then(|o| o.as_bool()).unwrap_or(false);
                    let pre = format!("{}/", path.to_lowercase());
                    let files = idx
                        .nodes
                        .values()
                        .filter(|n| !n.is_dir() && n.path.to_lowercase().starts_with(&pre))
                        .count();
                    (k.clone(), path, title, off, files)
                })
                .collect();
            list.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
            list
        };
        let mut folder_channels = shared.cfg.lock().unwrap().folder_channels;
        card(ui, |ui| {
            card_header(
                ui,
                "Folders = private channels",
                if folder_channels {
                    "Each folder in the drive is a private channel in Telegram"
                } else {
                    "Off: everything is stored in one private channel"
                },
            );
            ui.horizontal(|ui| {
                let btn = if folder_channels { "Turn off" } else { "Turn on" };
                if secondary(ui, btn).clicked() {
                    let now = {
                        let mut c = shared.cfg.lock().unwrap();
                        c.folder_channels = !c.folder_channels;
                        c.folder_channels
                    };
                    folder_channels = now;
                    shared.save_cfg();
                    shared.log(if now {
                        "Folders = private channels: ON. Each folder uses a private channel."
                    } else {
                        "Folders = private channels: OFF. All folders and files are stored in the one private channel."
                    });
                }
                ui.label(
                    RichText::new(if folder_channels {
                        "On: each folder is a private channel in Telegram."
                    } else {
                        "Off: all folders and files are stored in the one private channel. Folders exist only in the drive."
                    })
                    .size(12.0)
                    .color(MUTED),
                );
            });
            if folder_channels {
                let lines = [
                    "Every folder you create in the drive (outside the Telegram folder) becomes a private channel with the same name, and its files are stored there.",
                    "Every private channel you create on Telegram, even from your phone, becomes a folder here. What you send in the channel shows up in the folder.",
                    "Deleting the whole folder only removes it from the drive: the channel stays on Telegram, with everything. Use Bring back to return it.",
                ];
                for l in lines {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("•").color(ACCENT));
                        ui.label(RichText::new(l).size(12.0).color(MUTED));
                    });
                }
            } else {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("•").color(ACCENT));
                    ui.label(RichText::new("No new private channels are made for folders. Your Telegram private channels are not changed while the option is off.").size(12.0).color(MUTED));
                });
                if !folders.is_empty() {
                    ui.label(RichText::new("Folder channels from before stay on Telegram. They are not used for new files while the option is off.").size(11.5).color(DIM));
                }
            }
            ui.add_space(4.0);
            if folders.is_empty() {
                ui.label(RichText::new("No folder channels yet.").size(12.0).color(DIM));
            }
            for (key, path, title, off, files) in folders {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&title).size(13.0).strong().color(TEXT));
                        ui.label(
                            RichText::new(format!(
                                "{path} · {files} file(s) · {}",
                                if off { "removed from drive" } else { "synced" }
                            ))
                            .size(11.5)
                            .color(DIM),
                        );
                    });
                    if off {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if secondary(ui, "Bring back").clicked() {
                                let _ = shared.cmd_tx.send(Command::ReactivateFolder { key: key.clone() });
                            }
                        });
                    }
                });
            }
        });
        ui.add_space(10.0);

        // ---- chats to sync ----
        card(ui, |ui| {
            card_header(
                ui,
                "Chats to sync",
                if folder_channels {
                    "Pick where to bring files from (they go into the Telegram folder). Your private channels don't show up here because they already became folders."
                } else {
                    "Pick where to bring files from (they go into the Telegram folder). Your own private channels are not listed."
                },
            );
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.chat_search)
                        .hint_text("Search chats...")
                        .desired_width((ui.available_width() - 290.0).max(160.0))
                        .margin(egui::Margin::symmetric(10, 8)),
                );
                let mine_lbl = if self.only_mine { "Only mine (on)" } else { "Only mine" };
                if secondary(ui, mine_lbl).clicked() {
                    self.only_mine = !self.only_mine;
                }
                if secondary(ui, "Uncheck all").clicked() {
                    let rows = shared.chats.lock().unwrap().clone();
                    let on: Vec<(String, bool)> = rows.iter().map(|r| (r.key.clone(), false)).collect();
                    let _ = shared.cmd_tx.send(Command::SaveChats { on });
                }
            });
            ui.add_space(4.0);
            let rows = shared.chats.lock().unwrap().clone();
            let q = self.chat_search.trim().to_lowercase();
            let visible: Vec<crate::app::ChatRow> = rows
                .iter()
                .filter(|r| (!self.only_mine || r.mine) && (q.is_empty() || r.title.to_lowercase().contains(&q)))
                .cloned()
                .collect();
            if !chats_loaded {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(13.0));
                    ui.label(RichText::new(if logged_in { "Loading chats..." } else { "Sign in first." }).size(12.0).color(MUTED));
                });
            } else if visible.is_empty() {
                ui.label(RichText::new("No chats match.").size(12.0).color(DIM));
            }
            let mut toggles: Vec<(String, bool)> = Vec::new();
            egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                for r in &visible {
                    let mut on = r.on;
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut on, "").changed() {
                            toggles.push((r.key.clone(), on));
                        }
                        ui.label(RichText::new(short(&r.title, 60)).size(13.0).color(if on { TEXT } else { MUTED }));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let kind = if r.mine { format!("{} · yours", r.kind) } else { r.kind.clone() };
                            ui.label(RichText::new(kind).size(11.5).color(DIM));
                        });
                    });
                }
            });
            if !toggles.is_empty() {
                let mut all = shared.chats.lock().unwrap();
                for (k, v) in &toggles {
                    if let Some(row) = all.iter_mut().find(|r| r.key == *k) {
                        row.on = *v;
                    }
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if primary_enabled(ui, logged_in && chats_loaded, "Save selection").clicked() {
                    let on: Vec<(String, bool)> = shared.chats.lock().unwrap().iter().map(|r| (r.key.clone(), r.on)).collect();
                    let _ = shared.cmd_tx.send(Command::SaveChats { on });
                }
            });
        });
        ui.add_space(10.0);

        // ---- other computers ----
        card(ui, |ui| {
            card_header(ui, "Other computers", "Same account, same folders and files");
            ui.label(
                RichText::new("Install RustDrive on the other computer and sign in with the same account. The drive shows up the same, with the same folders and files. What you change on one computer shows up on the other in about 1 minute.")
                    .size(12.0)
                    .color(MUTED),
            );
            ui.add_space(4.0);
            if secondary_enabled(ui, logged_in, "Check for changes now").clicked() {
                let _ = shared.cmd_tx.send(Command::CheckChanges);
            }
        });
    }

    fn page_encryption(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Encryption", "Optional AES-256 encryption for files uploaded to Telegram");
        let (cifrar, key_ok) = {
            let cfg = self.shared.cfg.lock().unwrap();
            (cfg.cifrar, self.shared.key().is_some())
        };
        let (title, body, col, tint) = if !cifrar {
            (
                "Encryption is off",
                "Files are uploaded to Telegram as-is. Turn on encryption to scramble every new file with AES-256-CTR before it leaves this PC.",
                MUTED,
                CARD_HI,
            )
        } else if key_ok {
            (
                "Encryption is active",
                "The key is unlocked on this PC. New uploads are encrypted; existing files stay as they are.",
                GREEN,
                GREEN_TINT,
            )
        } else {
            (
                "Encryption is on, key locked",
                "The drive is encrypted but its key is locked on this PC. Enter the password to unlock it.",
                AMBER,
                AMBER_TINT,
            )
        };
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(40.0, 40.0), egui::Sense::hover());
                ui.painter().rect_filled(r, egui::CornerRadius::same(10), tint);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, "AES", FontId::proportional(11.0), col);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).size(17.0).strong().color(TEXT));
                    ui.label(RichText::new(body).size(12.5).color(MUTED));
                    ui.label(
                        RichText::new("AES-256-CTR per file · master key wrapped with scrypt + AES-256-GCM · Windows DPAPI on this PC")
                            .size(11.5)
                            .color(DIM),
                    );
                });
            });
        });
        ui.add_space(10.0);
        card(ui, |ui| {
            card_header(
                ui,
                if !cifrar { "Turn on encryption" } else { "Unlock on this PC" },
                if !cifrar {
                    "Choose a password (at least 6 characters). Do not lose it: without it, encrypted files cannot be recovered."
                } else {
                    "Enter the encryption password of this drive."
                },
            );
            let r = field(ui, "Encryption password", &mut self.enc_pw, "Encryption password", true, false);
            ui.horizontal(|ui| {
                let label = if !cifrar { "Enable encryption" } else if key_ok { "Unlocked" } else { "Unlock" };
                if primary_enabled(ui, !(cifrar && key_ok), label).clicked()
                    || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    self.encrypt_action();
                }
                if secondary_enabled(ui, cifrar && key_ok, "Forget key on this PC").clicked() {
                    self.confirm = Some(Confirm::ForgetKey);
                }
            });
        });
        ui.add_space(10.0);
        card(ui, |ui| {
            card_header(ui, "How it works", "Same format as Tele2Drive, so existing drives stay readable");
            let lines = [
                "Every file gets its own random 16-byte IV; the file is encrypted with AES-256-CTR before upload.",
                "The IV is stored in the index (part \"cx\"); the master key is wrapped by your password.",
                "On this PC the key is kept in DPAPI-protected key.dat; use Forget key to remove it.",
                "The password is never stored anywhere and never sent to Telegram.",
            ];
            for l in lines {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("•").color(ACCENT));
                    ui.label(RichText::new(l).size(12.5).color(MUTED));
                });
            }
        });
    }

    fn page_settings(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Settings", "Startup, cache and index backup");
        let (mut auto_start, mut auto_mount, mut cache) = {
            let cfg = self.shared.cfg.lock().unwrap();
            (cfg.auto_start, cfg.auto_mount, cfg.cache_size_gb)
        };
        let mut modo = {
            let cfg = self.shared.cfg.lock().unwrap();
            if cfg.modo_envio == "cache" { "cache".to_string() } else { "direto".to_string() }
        };
        let mut letter = {
            let cfg = self.shared.cfg.lock().unwrap();
            cfg.letter.chars().next().map(|c| c.to_ascii_uppercase()).unwrap_or('T').to_string()
        };

        card(ui, |ui| {
            card_header(ui, "Startup", "How RustDrive behaves when you sign in to Windows");
            let r1 = ui.checkbox(&mut auto_start, RichText::new("Start with Windows").strong().color(TEXT));
            ui.label(RichText::new("Adds a per-user Run entry so the app starts hidden in the tray when Windows starts.").size(12.0).color(MUTED));
            if r1.changed() {
                if crate::autostart::set(auto_start) || !auto_start {
                    self.shared.cfg.lock().unwrap().auto_start = auto_start;
                    self.shared.save_cfg();
                    self.shared.log(if auto_start { "Start with Windows enabled." } else { "Start with Windows disabled." });
                } else {
                    self.warn("Could not update the Windows startup entry.");
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Drive letter").strong().color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("drive_letter")
                        .selected_text(format!("{letter}:"))
                        .width(64.0)
                        .show_ui(ui, |ui| {
                            for c in 'D'..='Z' {
                                let s = c.to_string();
                                if ui.selectable_value(&mut letter, s.clone(), format!("{s}:")).changed() {
                                    self.shared.cfg.lock().unwrap().letter = s.clone();
                                    self.shared.save_cfg();
                                    self.shared.log(format!("Drive letter set to {s}:. Unmount and mount again to use it."));
                                }
                            }
                        });
                });
            });
            ui.label(RichText::new("Unmount and mount again after changing the letter.").size(12.0).color(MUTED));
            ui.add_space(4.0);
            let r2 = ui.checkbox(&mut auto_mount, RichText::new("Mount drive at launch").strong().color(TEXT));
            ui.label(RichText::new("Mounts the configured drive letter automatically after launch and when the session reconnects.").size(12.0).color(MUTED));
            if r2.changed() {
                self.shared.cfg.lock().unwrap().auto_mount = auto_mount;
                self.shared.save_cfg();
                self.shared.log(if auto_mount { "Mount at launch enabled." } else { "Mount at launch disabled." });
            }
        });
        ui.add_space(10.0);
        card(ui, |ui| {
            card_header(ui, "Upload mode", "How files go from Windows to Telegram");
            let r1 = ui.radio_value(&mut modo, "direto".to_string(), RichText::new("Direct upload (copy waits for Telegram)").strong().color(TEXT));
            ui.label(RichText::new("Mounts a real local disk with WinFsp: every write streams to Telegram while you copy, so the copy window moves at the real upload speed. Works for files of any size.").size(12.0).color(MUTED));
            ui.add_space(4.0);
            let r2 = ui.radio_value(&mut modo, "cache".to_string(), RichText::new("With disk cache (fast copy, upload in background)").strong().color(TEXT));
            ui.label(RichText::new("The copy finishes at disk speed and the upload continues in the background. Works for files of any size; uses space in the cache folder.").size(12.0).color(MUTED));
            if r1.changed() || r2.changed() {
                self.shared.cfg.lock().unwrap().modo_envio = modo.clone();
                self.shared.save_cfg();
                let (busy, mounted) = {
                    let u = self.shared.ui.lock().unwrap();
                    (u.busy_upload > 0, u.mounted)
                };
                if busy {
                    self.pending_mode_remount = true;
                    self.shared.log("Upload mode saved. The drive mounts again with the new mode as soon as the running upload finishes.");
                } else if mounted && !self.shared.is_mounting() {
                    // Apply at once: unmount, then mount again with the new mode.
                    self.shared.log(if modo == "cache" {
                        "Upload mode: with disk cache. Mounting the drive again..."
                    } else {
                        "Upload mode: direct upload. Mounting the drive again..."
                    });
                    self.remount_async();
                } else {
                    self.shared.log(if modo == "cache" {
                        "Upload mode: with disk cache. It will be used at the next mount."
                    } else {
                        "Upload mode: direct upload. It will be used at the next mount."
                    });
                }
            }
            ui.label(RichText::new("The drive mounts again with the new mode by itself when no copy is running.").size(12.0).color(DIM));
            if modo == "direto" && !crate::fuse_fs::available() {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "WinFsp is not installed, so direct upload is using the Windows WebDAV fallback. Explorer shows that as a network location (\\\\127.0.0.1@...). Install WinFsp for a real local disk like the normal setup.",
                    )
                    .size(12.5)
                    .color(AMBER),
                );
                ui.horizontal(|ui| {
                    if secondary(ui, "Install WinFsp").clicked() {
                        if drive::install_winfsp() {
                            self.shared.log("Started the WinFsp installer (administrator prompt). Quit RustDrive after it finishes, then start RustDrive again and mount.");
                            self.info("WinFsp installer started. Accept the administrator prompt, finish the installation, then restart RustDrive.");
                        } else {
                            self.warn("WinFsp installer not found next to RustDrive. Install WinFsp from winfsp.dev, then restart RustDrive.");
                        }
                    }
                    if let Some(lim) = drive::webclient_limit() {
                        if lim < drive::WEBCLIENT_MAX_LIMIT
                            && secondary(ui, "Raise WebDAV limit to 4 GB").clicked()
                        {
                            if drive::raise_webclient_limit() {
                                self.shared.log("Asked Windows (admin) to raise the WebDAV file-size limit to 4 GB. Restart Windows (or the WebClient service) and mount again for it to apply.");
                                self.info("File-size limit raised to 4 GB. Restart Windows or the WebClient service, then mount again.");
                            } else {
                                self.warn("Could not start the elevated limit change (UAC was cancelled).");
                            }
                        }
                    }
                });
                if let Some(lim) = drive::webclient_limit() {
                    if lim < drive::WEBCLIENT_MAX_LIMIT {
                        ui.label(RichText::new(format!("Fallback file-size limit: {} MB. Install WinFsp for a real local disk and no WebDAV size limit.", lim / 1_000_000)).size(11.5).color(MUTED));
                    }
                }
            }
            let cache = self.shared.dir.join("cache").join("rclone");
            let (pn, pb) = drive::pending_cache_info(&cache);
            if pn > 0 {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "Cache folder: {pn} file(s) ({} MB) not in Telegram yet.",
                        pb / (1024 * 1024)
                    ))
                    .size(12.5)
                    .color(AMBER),
                );
                ui.label(RichText::new("To send them, choose \"With disk cache\" and mount again. In direct mode they stay in the cache folder.").size(12.0).color(MUTED));
                ui.add_space(4.0);
                if secondary(ui, "Remove cached files").clicked() {
                    self.confirm = Some(Confirm::DiscardCache);
                }
            }
        });
        ui.add_space(10.0);
        card(ui, |ui| {
            card_header(
                ui,
                "Download cache",
                "Recently opened files are kept on this PC; the oldest are deleted when the limit is reached",
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new("Limit").strong().color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if secondary_enabled(ui, cache < 100.0, "+").clicked() {
                        cache = (cache + 1.0).min(100.0);
                        self.shared.set_cache_size(cache);
                        self.shared.log(format!("Download cache limit: {}", fmt_gb(cache)));
                    }
                    ui.label(RichText::new(fmt_gb(cache)).size(16.0).strong().color(TEXT));
                    if secondary_enabled(ui, cache > 0.0, "-").clicked() {
                        cache = (cache - 1.0).max(0.0);
                        self.shared.set_cache_size(cache);
                        self.shared.log(format!("Download cache limit: {}", fmt_gb(cache)));
                    }
                });
            });
            ui.label(RichText::new("0 GB turns the limit off (unlimited cache)").size(12.0).color(MUTED));
            ui.label(RichText::new(format!("Currently used: {}", fmt_bytes(self.cache_used))).size(12.0).color(DIM));
        });
        ui.add_space(10.0);
        card(ui, |ui| {
            card_header(ui, "Data & backup", "Index, logs and the Telegram index backup");
            ui.label(RichText::new(self.shared.dir.display().to_string()).monospace().size(12.0).color(ACCENT_HI));
            ui.label(RichText::new("config.json · index.json · session.dat · key.dat · logs").size(11.5).color(DIM));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if secondary(ui, "Back up index now").clicked() {
                    let _ = self.shared.cmd_tx.send(Command::BackupNow);
                    self.shared.log("Index backup requested.");
                    self.info("Index backup requested.");
                }
                if secondary(ui, "Open data folder").clicked() {
                    drive::open_path(&self.shared.dir.display().to_string());
                }
            });
            let last = self.shared.cfg.lock().unwrap().last_backup_msg_id;
            let note = match last {
                Some(id) => format!("Last backup message: #{id} · the index is also pinned in the Telegram channel"),
                None => "The index is automatically backed up to the channel after changes".to_string(),
            };
            ui.label(RichText::new(note).size(11.5).color(DIM));
        });
    }

    fn page_activity(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Activity", "Live log of what the drive is doing");
        let logs: Vec<String> = self.shared.logs.lock().ok().map(|l| l.iter().cloned().collect()).unwrap_or_default();
        let height = (ui.available_height() - 46.0).max(200.0);
        egui::Frame::new()
            .fill(WELL)
            .stroke(Stroke::new(1.0, HAIRLINE))
            .corner_radius(egui::CornerRadius::same(12))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_height(height);
                ui.set_max_height(height);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        if logs.is_empty() {
                            ui.label(RichText::new("Nothing logged yet.").color(DIM));
                        }
                        for l in &logs {
                            let (col, rest) = match l.find(']') {
                                Some(end) => (ACCENT_HI, &l[..end + 1]),
                                None => (ACCENT_HI, ""),
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if !rest.is_empty() {
                                    ui.label(RichText::new(rest).monospace().color(col));
                                    ui.label(RichText::new(l[rest.len()..].trim_start()).monospace().color(Color32::from_rgb(205, 217, 235)));
                                } else {
                                    ui.label(RichText::new(l).monospace().color(Color32::from_rgb(205, 217, 235)));
                                }
                            });
                        }
                    });
            });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if secondary_enabled(ui, !logs.is_empty(), "Clear log").clicked() {
                self.shared.logs.lock().unwrap().clear();
            }
            ui.label(RichText::new(format!("{} entries · logs/activity.log", logs.len())).size(11.5).color(DIM));
        });
    }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()), f(a.a(), b.a()))
}

fn short(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        s.to_string()
    } else {
        let mut out: String = chars.into_iter().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
