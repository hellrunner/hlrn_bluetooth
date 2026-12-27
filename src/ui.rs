//! The window: a list of devices, the "add" page and settings.
use crate::bt::Ask;
use crate::engine::{Engine, Order, State};
use crate::model::{Device, Health, addr_text};
use crate::settings::{self, Settings};
use crate::theme::*;
use crate::{sys, tray};
use eframe::egui::{self, Color32, RichText};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const SIZE: [f32; 2] = [400.0, 540.0];
const GREEN: Color32 = Color32::from_rgb(120, 178, 110);
const AMBER: Color32 = Color32::from_rgb(222, 160, 72);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    Devices,
    Add,
    Settings,
}

pub struct App {
    engine: Arc<Engine>,
    page: Page,
    settings: Settings,
    saved: Settings,
    autostart: bool,
    confirm: Option<(Device, Order)>,
    pin: String,
    art: Art,
    /// The window itself; 0 in tests.
    window: isize,
    /// Started for the tray: hide after this many frames.
    hide_after: u8,
}

/// Shows the window in the corner near the clock, or hides it.
fn toggle(window: isize, visible: &AtomicBool, always_show: bool) {
    let h = HWND(window as *mut _);
    unsafe {
        let shown = IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool();
        if shown && !always_show {
            visible.store(false, Relaxed);
            let _ = ShowWindow(h, SW_HIDE);
            return;
        }
        if !shown {
            let (mut area, mut r) = (RECT::default(), RECT::default());
            let _ = ShowWindow(h, SW_RESTORE);
            let ok = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut area as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok();
            if ok && GetWindowRect(h, &mut r).is_ok() {
                let (x, y) = (area.right - (r.right - r.left) - 12, area.bottom - (r.bottom - r.top) - 12);
                let _ = SetWindowPos(h, None, x.max(area.left), y.max(area.top), 0, 0, SWP_NOSIZE | SWP_NOZORDER);
            }
        }
        visible.store(true, Relaxed);
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, demo: bool, page: Page, hidden: bool) -> Self {
        let ctx = cc.egui_ctx.clone();
        let c = ctx.clone();
        let engine = Engine::start(demo, move || c.request_repaint());
        let window = match cc.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        };
        if window != 0 && !demo {
            let (e, ctx) = (engine.clone(), ctx.clone());
            tray::start(engine.clone(), move |always| {
                toggle(window, &e.visible, always);
                e.wake();
                ctx.request_repaint();
            });
        }
        Self { window, hide_after: if hidden { 2 } else { 0 }, ..Self::build(&ctx, engine, page) }
    }

    fn build(ctx: &egui::Context, engine: Arc<Engine>, page: Page) -> Self {
        setup_style(ctx);
        let settings = if engine.demo { Settings::default() } else { settings::data_dir().map(|d| Settings::load(&d)).unwrap_or_default() };
        Self {
            page,
            saved: settings.clone(),
            settings,
            autostart: !engine.demo && settings::autostart(),
            confirm: None,
            pin: String::new(),
            art: Art::new(ctx),
            window: 0,
            hide_after: 0,
            engine,
        }
    }

    /// To the tray, or away for good when there is no icon to come back from.
    fn hide(&self, ctx: &egui::Context) {
        if tray::is_there() {
            self.engine.visible.store(false, Relaxed);
            // Not through egui: it does not know that the tray shows the window by itself, and would skip this.
            unsafe {
                let _ = ShowWindow(HWND(self.window as *mut _), SW_HIDE);
            }
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Without an icon there would be no way back, so then the window comes to the screen instead.
    fn start_in_tray(&self) {
        for _ in 0..20 {
            if tray::is_there() {
                self.engine.visible.store(false, Relaxed);
                unsafe {
                    let _ = ShowWindow(HWND(self.window as *mut _), SW_HIDE);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        unsafe {
            let _ = SetWindowPos(HWND(self.window as *mut _), None, 100, 100, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
        }
    }

    fn title_bar(&mut self, ui: &mut egui::Ui) {
        let bar = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), 32.0));
        if ui.interact(bar, ui.scope_id().with("title"), egui::Sense::click_and_drag()).drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&self.art.logo).fit_to_exact_size(egui::vec2(28.0, 28.0)));
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(8.0);
            ui.label(mono("hlrn_", 19.0, RED));
            ui.label(mono("bluetooth", 19.0, TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if close_button(ui) {
                    self.hide(ui.ctx());
                }
                ui.add_space(4.0);
                let open = self.page == Page::Settings;
                if ui.selectable_label(open, "Настройки").clicked() {
                    self.page = if open { Page::Devices } else { Page::Settings };
                }
            });
        });
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let (radio, busy) = {
            let s = self.engine.state();
            (s.radio, s.radio_busy || !s.ready)
        };
        ui.horizontal(|ui| {
            match radio {
                Some(on) => {
                    let text = if on { "Bluetooth включён" } else { "Bluetooth выключен" };
                    let r = ui.add_enabled(!busy, egui::Button::selectable(on, text));
                    if r.on_hover_text(if on { "Выключить: все устройства отключатся" } else { "Включить" }).clicked() {
                        self.engine.set_radio(!on);
                    }
                }
                None if busy => {
                    ui.weak("Смотрю устройства...");
                }
                None => {
                    ui.colored_label(RED, "Bluetooth-адаптер не найден");
                }
            }
            if busy {
                ui.spinner();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match self.page {
                Page::Devices => {
                    if ui.add_enabled(radio == Some(true), main_button("+ Добавить")).clicked() {
                        self.page = Page::Add;
                    }
                }
                _ => {
                    if ui.button("Назад").clicked() {
                        self.page = Page::Devices;
                    }
                }
            });
        });
    }

    fn message(&self, ui: &mut egui::Ui) {
        let mut s = self.engine.state();
        let Some((good, text)) = s.message.clone() else { return };
        let color = if good { GREEN } else { RED };
        let r = egui::Frame::new().fill(veil(14)).stroke(egui::Stroke::new(1.0, color.gamma_multiply(0.6))).inner_margin(egui::Margin::symmetric(12, 7)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
        });
        if r.response.interact(egui::Sense::click()).on_hover_text("Нажми, чтобы убрать").clicked() {
            s.message = None;
        }
    }

    fn devices_page(&mut self, ui: &mut egui::Ui) {
        let engine = self.engine.clone();
        let s = engine.state();
        if s.ready && s.devices.is_empty() {
            ui.weak("Пока ни одного устройства. Нажми \"Добавить\".");
        }
        let mut orders = vec![];
        for d in &s.devices {
            self.device(ui, &s, d, &mut orders);
        }
        drop(s);
        for (d, o) in orders {
            match o {
                Some(o @ (Order::Forget | Order::Repair)) => self.confirm = Some((d, o)),
                Some(o) => engine.order(&d, o),
                None => engine.cancel(d.addr),
            }
        }
    }

    fn device(&self, ui: &mut egui::Ui, s: &State, d: &Device, orders: &mut Vec<(Device, Option<Order>)>) {
        let job = s.jobs.get(&d.addr);
        let stuck = s.stuck(d);
        let (color, state) = match d.health() {
            _ if job.is_some() => (AMBER, job.map(|j| j.text.clone()).unwrap_or_default()),
            Health::Working => (GREEN, "Подключено".into()),
            Health::Useless if stuck => (RED, "Связь есть, но Windows его не видит".into()),
            Health::Useless => (AMBER, "Windows настраивает...".into()),
            Health::Away => (DIM, "Не подключено".to_string()),
        };
        let mut give = |o| orders.push((d.clone(), o));
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 34.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.5, color);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if job.is_some() {
                        if ui.button("Отмена").clicked() {
                            give(None);
                        }
                    } else {
                        ui.menu_button("...", |ui| {
                            if ui.button("Починить").on_hover_text("Удалить и сразу подключить заново").clicked() {
                                give(Some(Order::Repair));
                                ui.close();
                            }
                            if ui.button("Забыть").on_hover_text("Удалить из Windows").clicked() {
                                give(Some(Order::Forget));
                                ui.close();
                            }
                            ui.weak(addr_text(d.addr));
                        });
                        if stuck || s.trouble.contains_key(&d.addr) {
                            if ui.add(main_button("Починить")).clicked() {
                                give(Some(Order::Repair));
                            }
                        } else if !d.connected {
                            if ui.add(main_button("Подключить")).clicked() {
                                give(Some(Order::Connect));
                            }
                        } else if !d.le && ui.button("Отключить").clicked() {
                            // LE devices drop the link only by themselves.
                            give(Some(Order::Disconnect));
                        }
                    }
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add(egui::Label::new(bold(d.name.as_str(), 15.0)).truncate());
                        let battery = d.battery.map(|b| format!(" · {b}%")).unwrap_or_default();
                        ui.add(egui::Label::new(RichText::new(format!("{state}{battery}")).size(12.5).color(color)).truncate()).on_hover_text(d.kind.label());
                    });
                });
            });
            let more = match job {
                Some(j) => Some((TEXT, j.hint.clone())),
                None => s.trouble.get(&d.addr).map(|t| (DIM, t.clone())),
            };
            if let Some((color, text)) = more.filter(|(_, t)| !t.is_empty()) {
                ui.add(egui::Label::new(RichText::new(text).size(13.0).color(color)).wrap());
            }
        });
    }

    fn add_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Ищу устройства рядом");
        });
        ui.add(egui::Label::new(RichText::new("Включи на устройстве режим сопряжения. DualSense: отключи кабель, зажми Create и PS до частого мигания.").size(13.0).color(DIM)).wrap());
        let engine = self.engine.clone();
        let s = engine.state();
        let mut orders = vec![];
        for d in &s.found {
            let job = s.jobs.get(&d.addr);
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if job.is_some() {
                            if ui.button("Отмена").clicked() {
                                orders.push((d.clone(), None));
                            }
                        } else if ui.add_enabled(s.jobs.is_empty(), main_button("Подключить")).clicked() {
                            orders.push((d.clone(), Some(Order::Pair)));
                        }
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.add(egui::Label::new(bold(d.name.as_str(), 15.0)).truncate());
                            let text = job.map_or(d.kind.label().to_string(), |j| j.text.clone());
                            ui.label(RichText::new(text).size(12.5).color(if job.is_some() { AMBER } else { DIM }));
                        });
                    });
                });
            });
        }
        drop(s);
        for (d, o) in orders {
            match o {
                Some(o) => engine.order(&d, o),
                None => engine.cancel(d.addr),
            }
        }
    }

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        fn line(ui: &mut egui::Ui, name: &str, control: impl FnOnce(&mut egui::Ui)) {
            ui.horizontal(|ui| {
                ui.label(name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
            });
        }
        card(ui, |ui| {
            line(ui, "Запускать вместе с Windows", |ui| {
                let mut on = self.autostart;
                if ui.checkbox(&mut on, "").changed() && !self.engine.demo {
                    match settings::set_autostart(on) {
                        Ok(()) => self.autostart = on,
                        Err(e) => self.engine.state().message = Some((false, format!("Не получилось: {e}"))),
                    }
                }
            });
            let s = &mut self.settings;
            line(ui, "Прозрачность окна", |ui| {
                let mut clear = 100 - s.opacity;
                ui.label(format!("{clear}%"));
                ui.spacing_mut().slider_width = 110.0;
                ui.add(egui::Slider::new(&mut clear, 0..=70).show_value(false));
                s.opacity = 100 - clear;
            });
            line(ui, "Потёртости на фоне", |ui| {
                ui.checkbox(&mut s.texture, "");
            });
        });
        card(ui, |ui| {
            if ui.button("Bluetooth в Параметрах Windows").clicked() {
                sys::open("ms-settings:bluetooth");
            }
            if ui.button("Страница программы на GitHub").clicked() {
                sys::open(env!("CARGO_PKG_REPOSITORY"));
            }
            if ui.button("Закрыть программу совсем").clicked() {
                tray::remove();
                std::process::exit(0);
            }
            ui.label(RichText::new(format!("hlrn_bluetooth {}", env!("CARGO_PKG_VERSION"))).small().color(DIM));
        });
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some((d, order)) = self.confirm.clone() else { return };
        let (title, text, yes) = match order {
            Order::Repair => ("Починить?", format!("Удалю сопряжение и сразу подключу заново. Будь готов перевести устройство в режим сопряжения.\n\n{}", d.pair_hint()), "Починить"),
            _ => ("Забыть?", "Windows забудет устройство. Чтобы вернуть, его нужно будет добавить заново.".to_string(), "Забыть"),
        };
        dialog(ctx, title, |ui| {
            ui.label(bold(d.name.as_str(), 15.0));
            ui.add(egui::Label::new(text).wrap());
            ui.horizontal(|ui| {
                if ui.add(main_button(yes)).clicked() {
                    self.confirm = None;
                    self.engine.order(&d, order);
                }
                if ui.button("Оставить").clicked() {
                    self.confirm = None;
                }
            });
        });
    }

    fn question_window(&mut self, ctx: &egui::Context) {
        let mut s = self.engine.state();
        let Some(q) = &s.question else {
            self.pin.clear();
            return;
        };
        // None: no answer yet.
        let mut answer = None;
        dialog(ctx, "Сопряжение", |ui| {
            ui.label(bold(q.name.as_str(), 15.0));
            match &q.ask {
                Ask::ShowPin(pin) => {
                    ui.label("Введи этот код на устройстве:");
                    ui.label(mono(pin, 28.0, TEXT));
                }
                Ask::SamePin(pin) => {
                    ui.label("На устройстве такой же код?");
                    ui.label(mono(pin, 28.0, TEXT));
                    ui.horizontal(|ui| {
                        if ui.add(main_button("Да, такой же")).clicked() {
                            answer = Some(Some(String::new()));
                        }
                        if ui.button("Нет").clicked() {
                            answer = Some(None);
                        }
                    });
                }
                Ask::EnterPin => {
                    ui.label("Введи код устройства. Часто это 0000 или 1234.");
                    ui.add(egui::TextEdit::singleline(&mut self.pin).desired_width(140.0));
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!self.pin.trim().is_empty(), main_button("Готово")).clicked() {
                            answer = Some(Some(self.pin.trim().to_string()));
                        }
                        if ui.button("Отмена").clicked() {
                            answer = Some(None);
                        }
                    });
                }
            }
        });
        if let Some(a) = answer {
            let _ = q.answer.send(a);
            s.question = None;
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        // Saved once the mouse is released, not on every step of a slider.
        if self.settings != self.saved && !ui.input(|i| i.pointer.any_down()) {
            self.saved = self.settings.clone();
            if !cfg!(test) && !self.engine.demo && let Some(d) = settings::data_dir() {
                self.settings.save(&d);
            }
        }
        self.engine.search(self.page == Page::Add && self.engine.visible.load(Relaxed));
        let ctx = ui.ctx().clone();
        let window = ui.max_rect();
        let p = ui.painter();
        p.rect_filled(window, 0.0, BLACK.gamma_multiply(self.settings.opacity as f32 / 100.0));
        if self.settings.texture {
            let uv = egui::Rect::from_min_size(egui::Pos2::ZERO, window.size() / 512.0);
            p.image(self.art.grunge.id(), window, uv, Color32::WHITE);
        }
        p.rect_stroke(window, 0.0, egui::Stroke::new(1.0, veil(46)), egui::StrokeKind::Inside);
        // Torn red line under the title, thinner towards the end.
        for (from, to, dy, w) in [(0.0, 0.34, 0.0, 2.0), (0.06, 0.52, 1.5, 1.2), (0.30, 0.78, 0.5, 0.7)] {
            let y = window.top() + 47.0 + dy;
            let x = |t: f32| window.left() + 14.0 + (window.width() - 28.0) * t;
            p.line_segment([egui::pos2(x(from), y), egui::pos2(x(to), y - 1.0)], egui::Stroke::new(w, Color32::from_rgb(150, 30, 30)));
        }
        resize_edges(&ctx, window);
        let pad = egui::Frame::new().inner_margin(egui::Margin { left: 14, right: 14, top: 9, bottom: 4 });
        egui::Panel::top("header").frame(pad).show_separator_line(false).show(ui, |ui| {
            self.title_bar(ui);
            ui.add_space(9.0);
            self.header(ui);
            self.message(ui);
        });
        egui::CentralPanel::default().frame(pad).show(ui, |ui| {
            let asking = self.confirm.is_some() || self.engine.state().question.is_some();
            ui.add_enabled_ui(!asking, |ui| {
                egui::ScrollArea::vertical().id_salt(self.page as u8).auto_shrink([false, false]).show(ui, |ui| match self.page {
                    Page::Devices => self.devices_page(ui),
                    Page::Add => self.add_page(ui),
                    Page::Settings => self.settings_page(ui),
                });
            });
        });
        self.confirm_window(&ctx);
        self.question_window(&ctx);
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.confirm.is_some() {
                self.confirm = None;
            } else if self.page != Page::Devices {
                self.page = Page::Devices;
            } else {
                self.hide(&ctx);
            }
        }
    }
}

fn main_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(BLOOD)
}

fn dialog(ctx: &egui::Context, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_max_width(300.0);
        add(ui);
    });
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    /// Runs even when the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // Alt+F4 also only hides.
        if ctx.input(|i| i.viewport().close_requested()) && tray::is_there() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide(ctx);
        }
        if !self.engine.visible.load(Relaxed) {
            self.engine.search(false);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        // egui shows the window after the first frame, so it can hide only on the second one.
        if self.hide_after > 0 {
            self.hide_after -= 1;
            ui.ctx().request_repaint();
            if self.hide_after == 0 {
                self.start_in_tray();
            }
        }
        self.draw(ui);
        // "Linked but useless" depends on time, not only on events.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

    fn app(page: Page) -> (App, egui::Context) {
        let ctx = egui::Context::default();
        (App::build(&ctx, Engine::start(true, || {}), page), ctx)
    }

    /// Draws one frame and returns every text with its place.
    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<Event>) -> Vec<(String, Rect)> {
        fn texts(s: &Shape, v: &mut Vec<(String, Rect)>) {
            match s {
                Shape::Vec(l) => l.iter().for_each(|s| texts(s, v)),
                Shape::Text(t) => v.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                _ => {}
            }
        }
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(360.0, 540.0))), events, ..Default::default() };
        let out = ctx.run_ui(input, |ui| app.draw(ui));
        let mut v = vec![];
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut v));
        v
    }

    fn click(app: &mut App, ctx: &egui::Context, text: &str) {
        frame(app, ctx, vec![]);
        let shown = frame(app, ctx, vec![]);
        let pos = shown.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("no {text} in {shown:?}")).1.center();
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        for e in [Event::PointerMoved(pos), button(true), button(false)] {
            frame(app, ctx, vec![e]);
        }
    }

    fn has(app: &mut App, ctx: &egui::Context, text: &str) -> bool {
        frame(app, ctx, vec![]);
        frame(app, ctx, vec![]).iter().any(|(t, _)| t.contains(text))
    }

    #[test]
    fn everything_fits_the_narrowest_window() {
        for page in [Page::Devices, Page::Add, Page::Settings] {
            let (mut a, ctx) = app(page);
            a.engine.state().devices[0].name = "Очень длинное имя беспроводного устройства, которое не влезает".into();
            frame(&mut a, &ctx, vec![]);
            for (t, r) in frame(&mut a, &ctx, vec![]) {
                assert!(r.left() >= 0.0 && r.right() <= 360.0, "{page:?}: {t} {r:?}");
            }
        }
    }

    #[test]
    fn pages_open_and_close() {
        let (mut a, ctx) = app(Page::Devices);
        click(&mut a, &ctx, "+ Добавить");
        assert_eq!(a.page, Page::Add);
        assert!(has(&mut a, &ctx, "Keychron K2"));
        click(&mut a, &ctx, "Назад");
        assert_eq!(a.page, Page::Devices);
        click(&mut a, &ctx, "Настройки");
        assert_eq!(a.page, Page::Settings);
    }

    #[test]
    fn repair_asks_first() {
        let (mut a, ctx) = app(Page::Devices);
        click(&mut a, &ctx, "Починить");
        assert_eq!(a.confirm.as_ref().map(|(d, o)| (d.addr, *o)), Some((3, Order::Repair)));
        click(&mut a, &ctx, "Оставить");
        assert!(a.confirm.is_none() && a.engine.state().message.is_none());
    }

    #[test]
    fn code_question_is_answered() {
        let (mut a, ctx) = app(Page::Add);
        let (tx, rx) = std::sync::mpsc::channel();
        a.engine.state().question = Some(crate::engine::Question { name: "K2".into(), ask: Ask::SamePin("123456".into()), answer: tx });
        assert!(has(&mut a, &ctx, "123456"));
        click(&mut a, &ctx, "Да, такой же");
        assert_eq!(rx.try_recv(), Ok(Some(String::new())));
        assert!(a.engine.state().question.is_none());
    }
}
