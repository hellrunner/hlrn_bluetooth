//! The window: a list of devices, the "add" page and settings.
use crate::bt::Ask;
use crate::charge;
use crate::engine::{Engine, Order, State, low_notice};
use crate::model::{Device, Health, addr_text};
use crate::popup::Popup;
use crate::settings::{self, Corner, HEIGHTS, LOW_LEVELS, Settings};
use crate::theme::*;
use crate::{sys, tray};
use eframe::egui::{self, Color32, RichText};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

/// Width and the full height, which is 1x in the settings.
const FULL: [f32; 2] = [400.0, 540.0];
pub const SIZE: [f32; 2] = [FULL[0], FULL[1] * 0.75];
/// Dialogs and pages need at least this much.
const ROOMY: f32 = FULL[1] * 0.5;
const GREEN: Color32 = Color32::from_rgb(120, 178, 110);
const AMBER: Color32 = Color32::from_rgb(222, 160, 72);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    Devices,
    Add,
    Settings,
}

#[derive(Clone, Copy, PartialEq)]
enum Start {
    Open,
    Tray,
}

/// What was pressed on a device card.
#[derive(Clone, Copy)]
enum Click {
    Do(Order),
    Cancel,
    Rename,
}

/// A device card on its way to another place.
struct Drag {
    addr: u64,
    /// From the top of the card to the mouse.
    grab: f32,
}

pub struct App {
    engine: Arc<Engine>,
    page: Page,
    settings: Settings,
    saved: Settings,
    autostart: bool,
    confirm: Option<(Device, Order)>,
    pin: String,
    /// Address, the text being typed, and true until the field gets the cursor.
    rename: Option<(u64, String, bool)>,
    drag: Option<Drag>,
    /// Where cards are drawn while they make room, from the top of the list. Empty when all is still.
    tops: HashMap<u64, f32>,
    moving: bool,
    art: Art,
    popup: Arc<Popup>,
    /// What to do once the first frame is painted.
    start: Option<Start>,
    frames: u8,
    /// The window had the focus, so losing it means a click elsewhere.
    focused: bool,
    /// The window has already come up for the current question.
    called: bool,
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
        let mut app = Self::build(&ctx, engine, page);
        app.engine.wake_pad.store(app.settings.wake_pad, Relaxed);
        app.engine.state().low_at = app.settings.low_at;
        app.engine.state().order = app.settings.order.clone();
        app.engine.state().set_names(&app.settings.names);
        if window != 0 && !demo {
            app.popup = Arc::new(Popup::new(window, app.engine.clone(), &app.settings, app.height()));
            tray::start(app.engine.clone(), app.popup.clone());
            app.start = Some(if hidden { Start::Tray } else { Start::Open });
        }
        app
    }

    fn build(ctx: &egui::Context, engine: Arc<Engine>, page: Page) -> Self {
        setup_style(ctx);
        let settings = if engine.demo { Settings::default() } else { settings::data_dir().map(|d| Settings::load(&d)).unwrap_or_default() };
        Self {
            page,
            popup: Arc::new(Popup::new(0, engine.clone(), &settings, SIZE[1])),
            saved: settings.clone(),
            settings,
            autostart: !engine.demo && settings::autostart(),
            confirm: None,
            pin: String::new(),
            rename: None,
            drag: None,
            tops: HashMap::new(),
            moving: false,
            art: Art::new(ctx),
            start: None,
            frames: 0,
            focused: false,
            called: false,
            engine,
        }
    }

    /// The lowest window has room for one device only, so the row with the buttons is left out.
    fn compact(&self) -> bool {
        let s = self.engine.state();
        let calm = s.radio == Some(true) && s.jobs.is_empty() && s.question.is_none() && !matches!(s.message, Some((false, _)));
        self.settings.height == 25 && self.page == Page::Devices && self.confirm.is_none() && self.rename.is_none() && calm
    }

    fn height(&self) -> f32 {
        let chosen = FULL[1] * self.settings.height as f32 / 100.0;
        if self.compact() { chosen } else { chosen.max(ROOMY) }
    }

    /// To the tray, or away for good when there is no icon to come back from.
    fn hide(&self, ctx: &egui::Context) {
        if tray::is_there() {
            self.popup.hide();
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// The window opens off the screen; here it goes to its corner or to the tray.
    fn first_place(&mut self, ctx: &egui::Context) {
        // egui shows the window after the first frame, so earlier is of no use.
        self.frames = self.frames.saturating_add(1);
        if self.start.is_none() || self.frames < 2 {
            return ctx.request_repaint();
        }
        let start = self.start.take();
        // The icon is added on another thread and may need a moment.
        for _ in 0..20 {
            if tray::is_there() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Without an icon there would be no way back, so then the window opens anyway.
        if start == Some(Start::Tray) && tray::is_there() { self.popup.hide() } else { self.popup.show() }
    }

    /// A click on any other window sends this one back to the tray.
    fn hide_when_left(&mut self) {
        if self.start.is_some() || !self.engine.visible.load(Relaxed) {
            self.focused = false;
        } else if !self.popup.left() {
            self.focused = true;
        } else if std::mem::take(&mut self.focused) && tray::is_there() {
            self.popup.hide();
        }
    }

    fn title_bar(&mut self, ui: &mut egui::Ui, compact: bool) {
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
                if compact {
                    ui.add_space(4.0);
                    if ui.add(main_button("+")).on_hover_text("Добавить устройство").clicked() {
                        self.page = Page::Add;
                    }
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
        let ids: Vec<u64> = s.devices.iter().map(|d| d.addr).collect();
        if self.drag.as_ref().is_some_and(|d| !ids.contains(&d.addr)) {
            self.drag = None;
        }
        let start = ui.cursor().top();
        let mouse = ui.input(|i| i.pointer.latest_pos());
        // Top and bottom of every place in the list.
        let mut places = vec![];
        let mut held = None;
        let ease = 1.0 - (-18.0 * ui.input(|i| i.stable_dt).min(0.05)).exp();
        for d in &s.devices {
            let place = ui.cursor().top() - start;
            let dragged = self.drag.as_ref().filter(|g| g.addr == d.addr).map(|g| g.grab);
            let top = match (dragged, mouse, self.tops.get(&d.addr)) {
                (Some(grab), Some(m), _) => m.y - grab - start,
                (_, _, Some(old)) => old + (place - old) * ease,
                _ => place,
            };
            let shift = egui::emath::TSTransform::from_translation(egui::vec2(0.0, top - place));
            // The card itself is what the mouse grabs; its buttons lie above and work as usual.
            let sense = if ids.len() > 1 { egui::Sense::drag() } else { egui::Sense::hover() };
            let r = ui.scope_builder(egui::UiBuilder::new().id_salt(d.addr).sense(sense), |ui| {
                if dragged.is_some() {
                    // On a layer of its own, above the others.
                    let layer = egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("held"));
                    let clip = ui.clip_rect();
                    ui.scope_builder(egui::UiBuilder::new().layer_id(layer), |ui| {
                        // The clip moves together with the card, so it is moved back first.
                        ui.set_clip_rect(clip.translate(-shift.translation));
                        let back = ui.painter().add(egui::Shape::Noop);
                        let r = ui.scope(|ui| self.device(ui, &s, d, &mut orders)).response;
                        let frame = egui::epaint::RectShape::new(r.rect, 2.0, Color32::from_rgb(28, 20, 20), egui::Stroke::new(1.0, RED), egui::StrokeKind::Inside);
                        ui.painter().set(back, frame);
                    });
                    ui.ctx().transform_layer_shapes(layer, shift);
                } else {
                    ui.with_visual_transform(shift, |ui| self.device(ui, &s, d, &mut orders));
                }
            })
            .response;
            if ids.len() > 1 && (r.hovered() || r.dragged()) {
                ui.ctx().set_cursor_icon(if dragged.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            }
            // Not at once: a press on a button of the card must stay a click.
            if self.drag.is_none()
                && r.dragged()
                && let (Some(m), Some(from)) = (mouse, ui.input(|i| i.pointer.press_origin()))
                && m.distance(from) > 6.0
            {
                held = Some(Drag { addr: d.addr, grab: from.y - r.rect.top() });
            }
            places.push((place, r.rect.bottom() - start));
            self.tops.insert(d.addr, top);
        }
        drop(s);
        if held.is_some() {
            self.drag = held;
        }
        // A release outside of everything, or with the window hidden.
        if !ui.input(|i| i.pointer.any_down()) {
            self.drag = None;
        }
        if let Some(from) = self.drag.as_ref().and_then(|g| ids.iter().position(|a| *a == g.addr)) {
            let top = self.tops[&ids[from]];
            let bottom = top + places[from].1 - places[from].0;
            let middle = |i: usize| (places[i].0 + places[i].1) / 2.0;
            let to = if from > 0 && top < middle(from - 1) {
                from - 1
            } else if from + 1 < ids.len() && bottom > middle(from + 1) {
                from + 1
            } else {
                from
            };
            if to != from {
                let mut order = ids.clone();
                order.swap(from, to);
                // Devices that are away for a moment, say during a repair, keep their place.
                order.extend(self.settings.order.iter().filter(|a| !ids.contains(a)));
                engine.state().set_order(&order);
                self.settings.order = order;
            }
            // Near the edge the list scrolls by itself.
            let view = ui.clip_rect();
            if let Some(m) = mouse {
                let push = (view.top() + 18.0 - m.y).max(0.0) - (m.y - view.bottom() + 18.0).max(0.0);
                if push != 0.0 {
                    ui.scroll_with_delta(egui::vec2(0.0, push.clamp(-18.0, 18.0) * 0.4));
                }
            }
            ui.ctx().request_repaint();
        } else if ids.iter().zip(&places).any(|(a, p)| (self.tops[a] - p.0).abs() > 0.5) && self.moving {
            ui.ctx().request_repaint();
        } else {
            self.moving = false;
            self.tops.clear();
        }
        self.moving |= self.drag.is_some();
        for (d, o) in orders {
            match o {
                Click::Do(o @ (Order::Forget | Order::Repair)) => self.confirm = Some((d, o)),
                Click::Do(o) => engine.order(&d, o),
                Click::Cancel => engine.cancel(d.addr),
                Click::Rename => self.rename = Some((d.addr, d.title, true)),
            }
        }
    }

    fn device(&self, ui: &mut egui::Ui, s: &State, d: &Device, orders: &mut Vec<(Device, Click)>) {
        let job = s.jobs.get(&d.addr);
        let stuck = s.stuck(d);
        // Words only for what the lamp and the button can not tell.
        let (color, state) = match d.health() {
            _ if job.is_some() => (AMBER, job.map(|j| j.text.as_str())),
            Health::Working => (GREEN, None),
            Health::Useless if stuck => (RED, None),
            Health::Useless => (AMBER, Some("Windows настраивает...")),
            Health::Away => (DIM.gamma_multiply(0.6), None),
        };
        let mut give = |c| orders.push((d.clone(), c));
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 40.0), egui::Sense::hover());
                if d.connected {
                    ui.painter().circle_filled(dot.center(), 8.0, color.gamma_multiply(0.22));
                }
                ui.painter().circle_filled(dot.center(), 4.5, color);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if job.is_some() {
                        if ui.button("Отмена").clicked() {
                            give(Click::Cancel);
                        }
                    } else {
                        ui.menu_button("...", |ui| {
                            for (name, hint, click) in [
                                ("Переименовать", "Только в этой программе", Click::Rename),
                                ("Починить", "Удалить и сразу подключить заново", Click::Do(Order::Repair)),
                                ("Забыть", "Удалить из Windows", Click::Do(Order::Forget)),
                            ] {
                                if ui.button(name).on_hover_text(hint).clicked() {
                                    give(click);
                                    ui.close();
                                }
                            }
                            ui.weak(&d.name);
                            ui.weak(addr_text(d.addr));
                        });
                        if stuck || s.trouble.contains_key(&d.addr) {
                            if ui.add(main_button("Починить")).clicked() {
                                give(Click::Do(Order::Repair));
                            }
                        } else if !d.connected {
                            if ui.add(main_button("Подключить")).clicked() {
                                give(Click::Do(Order::Connect));
                            }
                        } else if d.le {
                            // LE devices drop the link only by themselves, so there is no button.
                            ui.label(RichText::new("На связи").size(13.0).color(GREEN));
                        } else if ui.button("Отключить").clicked() {
                            give(Click::Do(Order::Disconnect));
                        }
                    }
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let last = s.charge.last(d.addr).filter(|_| !d.connected);
                        let percent = d.battery.or(last.map(|l| l.percent));
                        if state.is_none() && percent.is_none() {
                            // One line: in the middle of the card.
                            ui.add_space(9.0);
                        }
                        let name = bold(d.title.as_str(), 16.0).color(if d.connected { TEXT } else { DIM });
                        ui.add(egui::Label::new(name).truncate()).on_hover_text(d.kind.label());
                        if let Some(state) = state {
                            ui.add(egui::Label::new(RichText::new(state).size(13.0).color(color)).truncate());
                        } else if let Some(p) = percent {
                            let charging = s.readings.get(&d.addr).is_some_and(|r| r.charging);
                            let r = battery(ui, p, d.battery.is_some(), charging);
                            if let Some(l) = last {
                                r.on_hover_text(format!("Последний заряд, {}", charge::ago(charge::now().saturating_sub(l.at))));
                            }
                        }
                    });
                });
            });
            let more = match job {
                Some(j) => Some((TEXT, j.hint.clone())),
                None if stuck => Some((RED, "Связь есть, но Windows его не видит.".into())),
                None => s.trouble.get(&d.addr).map(|t| (DIM, t.clone())).or_else(|| {
                    let parts = &s.readings.get(&d.addr)?.parts;
                    Some((DIM, parts.iter().map(|(n, p)| format!("{n} {p}%")).collect::<Vec<_>>().join(" · ")))
                }),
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
        ui.add(egui::Label::new(RichText::new("Включи на устройстве режим сопряжения, индикатор должен часто мигать.").size(13.0).color(DIM)).wrap());
        egui::CollapsingHeader::new(RichText::new("Как это сделать?").size(13.0)).show(ui, |ui| {
            for (what, how) in [
                ("Наушники, колонка", "выключи и держи кнопку питания или Bluetooth около 7 секунд."),
                ("Мышь, клавиатура", "держи кнопку Bluetooth или номера канала около 3 секунд."),
                ("Геймпад Xbox", "включи и держи маленькую кнопку сопряжения сверху."),
                ("Геймпад PlayStation", "без кабеля зажми PS и Create (на PS4 - Share)."),
                ("Телефон, компьютер, телевизор", "открой на нём настройки Bluetooth."),
            ] {
                ui.add(egui::Label::new(RichText::new(format!("{what}: {how}")).size(13.0).color(DIM)).wrap());
            }
        });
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
                            ui.add(egui::Label::new(bold(d.title.as_str(), 15.0)).truncate());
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
        let s = &mut self.settings;
        card(ui, |ui| {
            line(ui, "Мало заряда", |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // Right to left, so listed backwards.
                for p in LOW_LEVELS.into_iter().rev() {
                    let name = if p == 0 { "Молчать".to_string() } else { format!("{p}%") };
                    ui.selectable_value(&mut s.low_at, p, name);
                }
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Уведомление от Windows.").size(12.5).color(DIM));
                if ui.small_button("Показать пример").clicked() && !self.engine.demo {
                    self.engine.state().notices.push(low_notice("Наушники (пример)", 20));
                }
            });
        });
        self.engine.state().low_at = s.low_at;
        card(ui, |ui| {
            line(ui, "Всегда читать заряд PlayStation", |ui| {
                ui.checkbox(&mut s.wake_pad, "");
            });
            ui.add(egui::Label::new(RichText::new("Включи, если у геймпада нет процента. Некоторые старые игры без Steam могут перестать его видеть до переподключения.").size(12.5).color(DIM)).wrap());
        });
        self.engine.wake_pad.store(s.wake_pad, Relaxed);
        let before = s.corner;
        card(ui, |ui| {
            ui.label("Где показывать окно");
            for row in [[(Corner::TopLeft, "Слева сверху"), (Corner::TopRight, "Справа сверху")], [(Corner::BottomLeft, "Слева снизу"), (Corner::BottomRight, "Справа снизу")]] {
                ui.columns(2, |c| {
                    for (ui, (corner, name)) in c.iter_mut().zip(row) {
                        ui.vertical_centered_justified(|ui| ui.selectable_value(&mut s.corner, corner, name));
                    }
                });
            }
            line(ui, "Высота окна", |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // Right to left, so listed backwards.
                for h in HEIGHTS.into_iter().rev() {
                    let name = format!("{}x", h as f32 / 100.0).replace('.', ",");
                    ui.selectable_value(&mut s.height, h, name);
                }
            });
            line(ui, "Отступ от края", |ui| {
                ui.label(format!("{}", s.gap));
                ui.spacing_mut().slider_width = 110.0;
                ui.add(egui::Slider::new(&mut s.gap, 0..=100).show_value(false));
            });
        });
        // The gap is applied in `draw` once the mouse is up: the window must not run away from under the slider.
        if before != s.corner {
            self.popup.stick(s);
        }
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
            ui.label(bold(d.title.as_str(), 15.0));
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

    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((addr, mut text, fresh)) = self.rename.take() else { return };
        // None: still typing. An empty name brings the usual one back.
        let mut done: Option<Option<String>> = None;
        dialog(ctx, "Как назвать?", |ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut text).char_limit(40).desired_width(280.0));
            if fresh {
                r.request_focus();
            }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.label(RichText::new("Имя меняется только в этой программе.").size(12.5).color(DIM));
            ui.horizontal(|ui| {
                if ui.add(main_button("Сохранить")).clicked() || enter {
                    done = Some(Some(text.trim().to_string()));
                }
                if ui.button("Как было").on_hover_text("Вернуть обычное имя").clicked() {
                    done = Some(Some(String::new()));
                }
                if ui.button("Отмена").clicked() {
                    done = Some(None);
                }
            });
        });
        match done {
            None => self.rename = Some((addr, text, false)),
            Some(None) => {}
            Some(Some(name)) => {
                if name.is_empty() {
                    self.settings.names.remove(&addr);
                } else {
                    self.settings.names.insert(addr, name);
                }
                self.engine.state().set_names(&self.settings.names);
            }
        }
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
            if self.settings.gap != self.saved.gap {
                self.popup.stick(&self.settings);
            }
            self.saved = self.settings.clone();
            if !cfg!(test) && !self.engine.demo && let Some(d) = settings::data_dir() {
                self.settings.save(&d);
            }
        }
        self.engine.search(self.page == Page::Add && self.engine.visible.load(Relaxed));
        if self.start.is_none() {
            self.popup.set_height(self.height());
        }
        let compact = self.compact();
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
        let pad = egui::Frame::new().inner_margin(egui::Margin { left: 14, right: 14, top: 9, bottom: 4 });
        egui::Panel::top("header").frame(pad).show_separator_line(false).show(ui, |ui| {
            self.title_bar(ui, compact);
            ui.add_space(9.0);
            if !compact {
                self.header(ui);
                self.message(ui);
            }
        });
        egui::CentralPanel::default().frame(pad).show(ui, |ui| {
            let asking = self.confirm.is_some() || self.rename.is_some() || self.engine.state().question.is_some();
            ui.add_enabled_ui(!asking, |ui| {
                egui::ScrollArea::vertical().id_salt(self.page as u8).auto_shrink([false, false]).show(ui, |ui| match self.page {
                    Page::Devices => self.devices_page(ui),
                    Page::Add => self.add_page(ui),
                    Page::Settings => self.settings_page(ui),
                });
            });
        });
        self.confirm_window(&ctx);
        self.rename_window(&ctx);
        self.question_window(&ctx);
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.confirm.is_some() || self.rename.is_some() {
                self.confirm = None;
                self.rename = None;
            } else if self.page != Page::Devices {
                self.page = Page::Devices;
            } else {
                self.hide(&ctx);
            }
        }
    }
}

/// A small battery and a large number. Not `live`: the last known level of a device that is away.
fn battery(ui: &mut egui::Ui, percent: u8, live: bool, charging: bool) -> egui::Response {
    let color = match percent {
        _ if !live => DIM,
        0..=20 => RED,
        21..=40 => AMBER,
        _ => GREEN,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        let (r, _) = ui.allocate_exact_size(egui::vec2(27.0, 13.0), egui::Sense::hover());
        let body = egui::Rect::from_min_max(r.min, r.max - egui::vec2(3.0, 0.0));
        let p = ui.painter();
        p.rect_stroke(body, 2.0, egui::Stroke::new(1.2, color), egui::StrokeKind::Inside);
        p.rect_filled(egui::Rect::from_center_size(egui::pos2(r.right() - 1.5, r.center().y), egui::vec2(2.0, 5.0)), 0.0, color);
        let inside = body.shrink(2.5);
        p.rect_filled(egui::Rect::from_min_size(inside.min, egui::vec2(inside.width() * percent.min(100) as f32 / 100.0, inside.height())), 0.0, color);
        ui.label(bold(format!("{percent}%"), 18.0).color(color));
        if charging {
            ui.label(RichText::new("заряжается").size(12.5).color(DIM));
        }
    })
    .response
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
        self.hide_when_left();
        if !self.engine.visible.load(Relaxed) {
            self.engine.search(false);
            // A device waits for a code: without an answer the pairing would fail in silence.
            let asked = self.engine.state().question.is_some();
            if asked && !std::mem::replace(&mut self.called, true) {
                self.popup.show();
            }
        }
        if self.called && self.engine.state().question.is_none() {
            self.called = false;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if self.start.is_some() {
            self.first_place(&ui.ctx().clone());
        }
        self.draw(ui);
        // Often enough to notice a click elsewhere at once; nothing is drawn while the window is hidden.
        ui.ctx().request_repaint_after(Duration::from_millis(150));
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

    /// A tall window, so that nothing is scrolled away.
    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<Event>) -> Vec<(String, Rect)> {
        frame_in(app, ctx, 900.0, events)
    }

    /// Draws one frame and returns every text with its place.
    fn frame_in(app: &mut App, ctx: &egui::Context, height: f32, events: Vec<Event>) -> Vec<(String, Rect)> {
        fn texts(s: &Shape, v: &mut Vec<(String, Rect)>) {
            match s {
                Shape::Vec(l) => l.iter().for_each(|s| texts(s, v)),
                Shape::Text(t) => v.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                _ => {}
            }
        }
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(SIZE[0], height))), events, ..Default::default() };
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
    fn everything_fits_the_window() {
        for page in [Page::Devices, Page::Add, Page::Settings] {
            let (mut a, ctx) = app(page);
            a.engine.state().devices[0].title = "Очень длинное имя беспроводного устройства, которое не влезает".into();
            if page == Page::Add {
                click(&mut a, &ctx, "Как это сделать?");
            }
            frame(&mut a, &ctx, vec![]);
            for (t, r) in frame(&mut a, &ctx, vec![]) {
                assert!(r.left() >= 0.0 && r.right() <= SIZE[0], "{page:?}: {t} {r:?}");
            }
        }
    }

    #[test]
    fn dialogs_fit_the_window() {
        use crate::model::Kind::*;
        let (mut a, ctx) = app(Page::Devices);
        let base = a.engine.state().devices[0].clone();
        let names = [("DualSense", Gamepad), ("DualShock 4", Gamepad), ("Xbox", Gamepad), ("Pad", Gamepad), ("Buds", Headphones), ("K", Keyboard), ("TV", Tv), ("?", Other)];
        for (name, kind) in names {
            for order in [Order::Repair, Order::Forget] {
                a.confirm = Some((Device { name: name.into(), kind, ..base.clone() }, order));
                for _ in 0..3 {
                    frame_in(&mut a, &ctx, ROOMY, vec![]);
                }
                let shown = frame_in(&mut a, &ctx, ROOMY, vec![]);
                let (_, r) = shown.iter().find(|(t, _)| t == "Оставить").expect("buttons");
                let (_, top) = shown.iter().find(|(t, _)| t.starts_with("Починить?") || t.starts_with("Забыть?")).expect("title");
                assert!(top.top() >= 4.0 && r.bottom() <= ROOMY - 12.0, "{name} {order:?}: {top:?} {r:?}");
            }
        }
    }

    #[test]
    fn heights() {
        let (mut a, ctx) = app(Page::Devices);
        for (percent, height) in [(100, 540.0), (75, 405.0), (50, 270.0), (25, 135.0)] {
            a.settings.height = percent;
            assert_eq!(a.height(), height);
        }
        // The lowest one shows a whole device and still leads everywhere.
        frame_in(&mut a, &ctx, 135.0, vec![]);
        let shown = frame_in(&mut a, &ctx, 135.0, vec![]);
        assert!(shown.iter().any(|(t, r)| t == "65%" && r.bottom() < 125.0), "{shown:?}");
        assert!(!shown.iter().any(|(t, _)| t.starts_with("Bluetooth")));
        click(&mut a, &ctx, "+");
        assert_eq!((a.page, a.height()), (Page::Add, ROOMY));
        a.page = Page::Devices;
        a.engine.state().message = Some((false, "x".into()));
        assert_eq!(a.height(), ROOMY);
        a.engine.state().message = None;
        a.engine.state().radio = Some(false);
        assert_eq!(a.height(), ROOMY);
    }

    fn mouse(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() }
    }

    fn names(a: &App) -> Vec<u64> {
        a.engine.state().devices.iter().map(|d| d.addr).collect()
    }

    #[test]
    fn devices_are_dragged() {
        let (mut a, ctx) = app(Page::Devices);
        frame(&mut a, &ctx, vec![]);
        let shown = frame(&mut a, &ctx, vec![]);
        let start = names(&a);
        let y = |name: &str| shown.iter().find(|(t, _)| t == name).unwrap().1.center().y;
        let (from, to) = (egui::pos2(150.0, y("DualSense")), egui::pos2(150.0, y("MX Master 3S") + 20.0));
        frame(&mut a, &ctx, vec![Event::PointerMoved(from)]);
        frame(&mut a, &ctx, vec![mouse(from, true)]);
        for i in 0..=30 {
            frame(&mut a, &ctx, vec![Event::PointerMoved(from + (to - from) * (i as f32 / 30.0))]);
        }
        // Still in hand: the card follows the mouse.
        let held = frame(&mut a, &ctx, vec![]);
        let card = held.iter().find(|(t, _)| t == "DualSense").unwrap().1;
        assert!((card.center().y - to.y).abs() < 2.0, "{card:?} {to:?}");
        frame(&mut a, &ctx, vec![mouse(to, false)]);
        for _ in 0..60 {
            frame(&mut a, &ctx, vec![]);
        }
        let wanted = [&start[1..], &start[..1]].concat();
        assert_eq!((names(&a), &a.settings.order), (wanted.clone(), &wanted));
        assert!(a.drag.is_none() && a.tops.is_empty() && a.confirm.is_none());
        // A refresh keeps the order.
        let list = a.engine.state().devices.iter().rev().cloned().collect();
        a.engine.state().take(list);
        assert_eq!(names(&a), wanted);
    }

    #[test]
    fn a_click_does_not_move_anything() {
        let (mut a, ctx) = app(Page::Devices);
        let start = names(&a);
        click(&mut a, &ctx, "DualSense");
        click(&mut a, &ctx, "Отключить");
        assert_eq!((names(&a), a.settings.order.len()), (start, 0));
        assert!(a.engine.state().message.is_some());
    }

    #[test]
    fn devices_are_renamed() {
        let (mut a, ctx) = app(Page::Devices);
        assert!(has(&mut a, &ctx, "DualSense") && !has(&mut a, &ctx, "Wireless Controller"));
        let start = |a: &mut App| a.rename = Some((1, "DualSense".into(), true));
        start(&mut a);
        frame(&mut a, &ctx, vec![]);
        frame(&mut a, &ctx, vec![Event::Text(" синий".into())]);
        click(&mut a, &ctx, "Сохранить");
        assert!(a.rename.is_none() && has(&mut a, &ctx, "DualSense синий"));
        // The name survives a refresh and is used in messages.
        let list = a.engine.state().devices.clone();
        a.engine.state().take(list);
        assert_eq!((a.engine.state().devices[0].title.as_str(), a.settings.names[&1].as_str()), ("DualSense синий", "DualSense синий"));
        start(&mut a);
        click(&mut a, &ctx, "Как было");
        assert!(a.settings.names.is_empty() && !has(&mut a, &ctx, "синий"));
        start(&mut a);
        click(&mut a, &ctx, "Отмена");
        assert!(a.rename.is_none() && a.settings.names.is_empty());
    }

    #[test]
    fn low_level_is_chosen_in_settings() {
        let (mut a, ctx) = app(Page::Settings);
        for (name, percent) in [("Молчать", 0), ("30%", 30), ("10%", 10)] {
            click(&mut a, &ctx, name);
            assert_eq!((a.settings.low_at, a.engine.state().low_at), (percent, percent));
        }
    }

    #[test]
    fn height_is_chosen_in_settings() {
        let (mut a, ctx) = app(Page::Settings);
        for (name, percent) in [("1x", 100), ("0,5x", 50), ("0,25x", 25), ("0,75x", 75)] {
            click(&mut a, &ctx, name);
            assert_eq!(a.settings.height, percent);
        }
    }

    #[test]
    fn list_scrolls() {
        let (mut a, ctx) = app(Page::Devices);
        let last = |a: &mut App, ctx: &egui::Context, events| frame_in(a, ctx, SIZE[1], events).iter().find(|(t, _)| t == "MX Master 3S").map(|(_, r)| r.bottom());
        let list = egui::pos2(200.0, 180.0);
        last(&mut a, &ctx, vec![Event::PointerMoved(list)]);
        for _ in 0..60 {
            let wheel = Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -40.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Default::default() };
            last(&mut a, &ctx, vec![wheel]);
        }
        assert!(last(&mut a, &ctx, vec![]).is_some_and(|y| y < SIZE[1]));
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
    fn last_charge_is_shown() {
        let (mut a, ctx) = app(Page::Devices);
        assert!(has(&mut a, &ctx, "70%"));
        assert!(has(&mut a, &ctx, "Левый 80% · Правый 70% · Кейс 50%"));
        assert!(has(&mut a, &ctx, "45%"));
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
