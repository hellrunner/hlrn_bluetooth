//! Keeps the state fresh and does the long jobs in the background. The window and the tray only read it and give orders.
use crate::bt::{self, Ask};
use crate::charge::{self, Alarm, Charge};
use crate::model::{Device, Health, arrange, short_name, tidy};
use crate::power::{Reading, Way};
use crate::sys::{self, Res};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A fresh link needs a few seconds before Windows creates the input device.
const SETTLE: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Order {
    Connect,
    Disconnect,
    Forget,
    /// Forget and pair again in one go.
    Repair,
    /// Pair a device found in the air.
    Pair,
}

pub struct Job {
    pub text: String,
    pub hint: String,
    pub cancel: Arc<AtomicBool>,
}

pub struct Question {
    pub name: String,
    pub ask: Ask,
    pub answer: Sender<Option<String>>,
}

#[derive(Default)]
pub struct State {
    /// False until the first look at the devices is over.
    pub ready: bool,
    /// None: no adapter.
    pub radio: Option<bool>,
    pub radio_busy: bool,
    pub devices: Vec<Device>,
    pub found: Vec<Device>,
    pub jobs: HashMap<u64, Job>,
    /// What went wrong with a device; shown on its card.
    pub trouble: HashMap<u64, String>,
    since: HashMap<u64, Instant>,
    pub charge: Charge,
    /// Battery levels asked from the devices themselves.
    pub readings: HashMap<u64, Reading>,
    /// See Settings::order.
    pub order: Vec<u64>,
    /// See Settings::names.
    names: BTreeMap<u64, String>,
    pub low_at: u8,
    alarm: Alarm,
    /// Notifications for the tray to show: title and text.
    pub notices: Vec<(String, String)>,
    pub message: Option<(bool, String)>,
    pub question: Option<Question>,
}

impl State {
    /// Linked for a while and still no input device.
    pub fn stuck(&self, d: &Device) -> bool {
        d.health() == Health::Useless && self.since.get(&d.addr).is_some_and(|t| t.elapsed() > SETTLE)
    }

    pub fn take(&mut self, mut devices: Vec<Device>) {
        let now = Instant::now();
        self.readings.retain(|a, _| devices.iter().any(|d| d.addr == *a && d.connected));
        for d in &mut devices {
            // The device itself knows better than Windows.
            d.title = self.title(d);
            d.battery = self.readings.get(&d.addr).map(|r| r.percent).or(d.battery);
        }
        self.since.retain(|a, _| devices.iter().any(|d| d.addr == *a && d.connected));
        for d in &devices {
            if d.connected {
                self.since.entry(d.addr).or_insert(now);
            }
            if d.health() == Health::Working {
                self.trouble.remove(&d.addr);
            }
        }
        self.charge.note(&devices, charge::now());
        let paired: HashSet<u64> = devices.iter().map(|d| d.addr).collect();
        self.found.retain(|d| !paired.contains(&d.addr));
        arrange(&mut devices, &self.order);
        self.devices = devices;
        self.warn();
    }

    pub fn set_order(&mut self, order: &[u64]) {
        self.order = order.to_vec();
        arrange(&mut self.devices, order);
    }

    fn warn(&mut self) {
        for d in &self.devices {
            let Some(percent) = d.battery.filter(|_| d.connected) else { continue };
            let charging = self.readings.get(&d.addr).is_some_and(|r| r.charging);
            if self.alarm.check(d.addr, percent, charging, self.low_at) {
                self.notices.push(low_notice(&d.title, percent));
            }
        }
    }

    fn title(&self, d: &Device) -> String {
        self.names.get(&d.addr).cloned().unwrap_or_else(|| short_name(&d.name).to_string())
    }

    pub fn set_names(&mut self, names: &BTreeMap<u64, String>) {
        self.names = names.clone();
        let titles: Vec<String> = self.devices.iter().map(|d| self.title(d)).collect();
        for (d, t) in self.devices.iter_mut().zip(titles) {
            d.title = t;
        }
    }

    pub fn see(&mut self, mut d: Device) {
        // Nameless ones are mostly phones and trackers with changing addresses.
        if d.name.is_empty() || self.devices.iter().any(|p| p.addr == d.addr) {
            return;
        }
        d.title = self.title(&d);
        // A device with both radios is paired through the classic one.
        self.found.retain(|f| f.id != d.id);
        self.found.push(d);
        self.found = tidy(std::mem::take(&mut self.found));
    }
}

pub fn low_notice(name: &str, percent: u8) -> (String, String) {
    (format!("Мало заряда: {percent}%"), format!("{name}: пора на зарядку."))
}

pub struct Engine {
    state: Mutex<State>,
    kick: (Mutex<bool>, Condvar),
    pub visible: AtomicBool,
    searching: AtomicBool,
    painter: Box<dyn Fn() + Send + Sync>,
    pub demo: bool,
    pub wake_pad: AtomicBool,
}

impl Engine {
    pub fn start(demo: bool, repaint: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        let e = Arc::new(Self {
            state: Mutex::default(),
            kick: Default::default(),
            visible: AtomicBool::new(true),
            searching: AtomicBool::new(false),
            painter: Box::new(repaint),
            demo,
            wake_pad: AtomicBool::new(false),
        });
        if demo {
            crate::demo::fill(&mut e.state());
        } else {
            if let Some(dir) = crate::settings::data_dir() {
                e.state().charge = Charge::load(&dir);
            }
            let me = e.clone();
            std::thread::spawn(move || {
                sys::init_thread();
                let mut next = HashMap::new();
                loop {
                    std::thread::sleep(Duration::from_secs(2));
                    me.measure(&mut next);
                }
            });
            let me = e.clone();
            std::thread::spawn(move || {
                sys::init_thread();
                loop {
                    me.refresh();
                    let wait = Duration::from_millis(if me.visible.load(Relaxed) { 1500 } else { 6000 });
                    let kicked = me.kick.0.lock().unwrap_or_else(|p| p.into_inner());
                    let (mut kicked, _) = me.kick.1.wait_timeout_while(kicked, wait, |k| !*k).unwrap_or_else(|p| p.into_inner());
                    *kicked = false;
                }
            });
        }
        e
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn repaint(&self) {
        (self.painter)();
    }

    /// Look at the devices right now.
    pub fn wake(&self) {
        *self.kick.0.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.kick.1.notify_all();
    }

    fn refresh(&self) {
        let (radio, devices) = (bt::radio_on(), bt::paired());
        let mut s = self.state();
        s.radio = radio;
        match devices {
            Ok(d) => s.take(d),
            Err(e) if !s.ready => s.message = Some((false, format!("Не удалось прочитать устройства. {e}"))),
            Err(_) => {}
        }
        s.ready = true;
        drop(s);
        self.repaint();
    }

    /// Asks connected devices for their battery, each at its own pace.
    fn measure(&self, next: &mut HashMap<u64, Instant>) {
        let due: Vec<Device> = {
            let s = self.state();
            next.retain(|a, _| s.since.contains_key(a));
            // A fresh link is left alone: hlrn_ps5_gamepad, for one, must get the pad first.
            let settled = |d: &&Device| s.since.get(&d.addr).is_some_and(|t| t.elapsed() > SETTLE) && !s.jobs.contains_key(&d.addr);
            s.devices.iter().filter(settled).filter(|d| next.get(&d.addr).is_none_or(|t| *t <= Instant::now())).cloned().collect()
        };
        if due.is_empty() {
            return;
        }
        let tree = sys::Tree::read();
        for d in due {
            let Some(way) = Way::of(&d, &tree) else {
                next.insert(d.addr, Instant::now() + Duration::from_secs(600));
                continue;
            };
            let wake = self.wake_pad.load(Relaxed);
            let read = std::panic::catch_unwind(|| way.read(&d, wake));
            // While nobody looks, there is no hurry.
            let slower = if self.visible.load(Relaxed) { 1 } else { 4 };
            next.insert(d.addr, Instant::now() + way.pause() * slower);
            let mut s = self.state();
            if let Ok(Ok(r)) = read
                && let Some(shown) = s.devices.iter_mut().find(|x| x.addr == d.addr && x.connected)
            {
                shown.battery = Some(r.percent);
                s.readings.insert(d.addr, r);
                let s = &mut *s;
                s.charge.note(&s.devices, charge::now());
                s.warn();
            }
            drop(s);
            self.repaint();
        }
    }

    fn say(&self, good: bool, text: impl Into<String>) {
        self.state().message = Some((good, text.into()));
        self.repaint();
    }

    pub fn set_radio(self: &Arc<Self>, on: bool) {
        if self.demo {
            self.state().radio = Some(on);
            return;
        }
        self.state().radio_busy = true;
        let me = self.clone();
        std::thread::spawn(move || {
            sys::init_thread();
            if let Err(e) = bt::set_radio(on) {
                me.say(false, e);
            }
            me.refresh();
            me.state().radio_busy = false;
            me.repaint();
        });
    }

    /// Search the air while the "add" page is open.
    pub fn search(self: &Arc<Self>, on: bool) {
        if self.searching.swap(on, Relaxed) == on || self.demo || !on {
            return;
        }
        self.state().found.clear();
        let (me, stop, seen) = (self.clone(), self.clone(), self.clone());
        std::thread::spawn(move || {
            sys::init_thread();
            // Pairing and searching at the same time disturb each other.
            let stop = move || !stop.searching.load(Relaxed) || !stop.state().jobs.is_empty();
            while me.searching.load(Relaxed) {
                let s = seen.clone();
                if let Err(e) = bt::search(&stop, move |d| {
                    s.state().see(d);
                    s.repaint();
                }) {
                    me.say(false, format!("Поиск не запустился. {e}"));
                    me.searching.store(false, Relaxed);
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        });
    }

    pub fn cancel(&self, addr: u64) {
        if let Some(j) = self.state().jobs.get(&addr) {
            j.cancel.store(true, Relaxed);
        }
    }

    pub fn order(self: &Arc<Self>, d: &Device, order: Order) {
        if self.demo {
            self.say(true, "Это демо: на компьютере ничего не меняется.");
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut s = self.state();
            if s.jobs.contains_key(&d.addr) {
                return;
            }
            s.message = None;
            s.trouble.remove(&d.addr);
            s.jobs.insert(d.addr, Job { text: "Минуту...".into(), hint: String::new(), cancel: cancel.clone() });
        }
        let (me, d) = (self.clone(), d.clone());
        std::thread::spawn(move || {
            sys::init_thread();
            let run = Run { e: &me, d: &d, cancel: &cancel };
            // A panic must not leave the card busy for ever.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match order {
                Order::Connect => run.connect(),
                Order::Disconnect => run.disconnect(),
                Order::Forget => run.forget(),
                Order::Repair => run.repair(),
                Order::Pair => run.pair(),
            }))
            .unwrap_or_else(|_| Err("Внутренняя ошибка программы.".into()));
            me.refresh();
            let mut s = me.state();
            s.jobs.remove(&d.addr);
            match result {
                // Repair was stopped after the old pairing had gone.
                Err(text) if order == Order::Repair && !s.devices.iter().any(|p| p.addr == d.addr) => s.message = Some((false, format!("{}: {text}", d.title))),
                _ if cancel.load(Relaxed) => {}
                Ok(text) => s.message = Some((true, text)),
                Err(text) if s.devices.iter().any(|p| p.addr == d.addr) => {
                    s.trouble.insert(d.addr, text);
                }
                Err(text) => s.message = Some((false, format!("{}: {text}", d.title))),
            }
            drop(s);
            me.repaint();
        });
    }
}

/// One job on one device.
struct Run<'a> {
    e: &'a Arc<Engine>,
    d: &'a Device,
    cancel: &'a Arc<AtomicBool>,
}

impl Run<'_> {
    fn step(&self, text: &str, hint: &str) {
        if let Some(j) = self.e.state().jobs.get_mut(&self.d.addr) {
            (j.text, j.hint) = (text.into(), hint.into());
        }
        self.e.repaint();
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }

    /// Waits until the device looks as asked. False: time is over or the user gave up.
    fn wait(&self, secs: u64, good: impl Fn(&Device) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end && !self.cancelled() {
            if bt::paired().is_ok_and(|l| l.iter().any(|d| d.addr == self.d.addr && good(d))) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        false
    }

    fn linked(&self) -> bool {
        bt::paired().is_ok_and(|l| l.iter().any(|d| d.addr == self.d.addr && d.connected))
    }

    fn connect(&self) -> Res<String> {
        let d = self.d;
        self.step("Подключаю...", d.wake_hint());
        // Gamepads, keyboards and mice call the computer themselves; the rest is called from here.
        if !d.kind.is_input() {
            let asked = if d.le { 0 } else { sys::audio_link(d.addr, true).unwrap_or(0) };
            if asked == 0 {
                let _ = bt::call(d);
            }
        }
        if self.wait(if d.kind.is_input() { 30 } else { 15 }, |d| d.health() == Health::Working) {
            return Ok(format!("{}: подключено", d.title));
        }
        Err(if self.linked() {
            "Связь есть, но Windows не создала устройство. Поможет \"Починить\"."
        } else {
            "Не ответило. Проверь, что оно включено и не подключено к другому устройству. Если не помогло, нажми \"Починить\"."
        }
        .into())
    }

    fn disconnect(&self) -> Res<String> {
        let d = self.d;
        self.step("Отключаю...", "");
        if d.kind.is_audio() {
            let _ = sys::audio_link(d.addr, false);
        }
        let dropped = sys::drop_link(d.addr);
        if self.wait(6, |d| !d.connected) {
            return Ok(format!("{}: отключено", d.title));
        }
        dropped?;
        Err("Устройство сразу подключилось снова. Выключи его кнопкой.".into())
    }

    fn forget(&self) -> Res<String> {
        self.step("Удаляю...", "");
        bt::forget(self.d)?;
        self.e.state().charge.forget(self.d.addr);
        Ok(format!("{}: удалено из Windows", self.d.title))
    }

    fn repair(&self) -> Res<String> {
        let d = self.d;
        self.step("Удаляю старое сопряжение...", "");
        bt::forget(d)?;
        self.step("Жду устройство", d.pair_hint());
        let end = Instant::now() + Duration::from_secs(90);
        let mut last = String::from("Устройство не нашлось.");
        while Instant::now() < end && !self.cancelled() {
            let Some(id) = self.look(end) else { break };
            self.step("Нашлось, подключаю...", "");
            match self.join(&id) {
                Ok(text) => return Ok(text),
                Err(e) => last = e,
            }
            self.step("Не вышло, пробую ещё раз", d.pair_hint());
            std::thread::sleep(Duration::from_secs(1));
        }
        Err(format!("{last} Старое сопряжение уже удалено: включи режим сопряжения и подключи через \"Добавить\"."))
    }

    /// Finds this very device in the air.
    fn look(&self, end: Instant) -> Option<String> {
        let hit = Arc::new(Mutex::new(None));
        let (h, addr) = (hit.clone(), self.d.addr);
        let done = || hit.lock().is_ok_and(|h| h.is_some());
        bt::search(|| done() || self.cancelled() || Instant::now() > end, move |d| {
            if d.addr == addr && let Ok(mut h) = h.lock() {
                *h = Some(d.id);
            }
        })
        .ok()?;
        hit.lock().ok()?.take()
    }

    fn pair(&self) -> Res<String> {
        self.step("Подключаю...", "");
        self.join(&self.d.id)
    }

    fn join(&self, id: &str) -> Res<String> {
        let d = self.d;
        let (e, name, cancel) = (self.e.clone(), d.title.clone(), self.cancel.clone());
        let asked = self.e.clone();
        let result = bt::pair(id, move |ask| {
            let (tx, rx) = channel();
            let wait = !matches!(ask, Ask::ShowPin(_));
            e.state().question = Some(Question { name: name.clone(), ask, answer: tx });
            e.repaint();
            if !wait {
                return Some(String::new());
            }
            let end = Instant::now() + Duration::from_secs(60);
            loop {
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(a) => return a,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) if Instant::now() < end && !cancel.load(Relaxed) => {}
                    Err(_) => return None,
                }
            }
        });
        asked.state().question = None;
        result?;
        self.step("Почти готово...", "Windows настраивает устройство.");
        if self.wait(20, |d| d.health() == Health::Working) {
            Ok(format!("{}: подключено", d.title))
        } else if self.linked() {
            Err("Связь есть, но Windows ещё не создала устройство. Подожди или нажми \"Починить\".".into())
        } else {
            Ok(format!("{}: добавлено. {}", d.title, d.wake_hint()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Kind;

    fn dev(name: &str, addr: u64, le: bool, connected: bool, input_ready: bool) -> Device {
        Device { id: format!("{addr}{le}"), addr, le, name: name.into(), title: String::new(), kind: Kind::Gamepad, paired: true, connected, battery: None, input_ready }
    }

    #[test]
    fn stuck_only_after_a_while() {
        let mut s = State::default();
        let d = dev("pad", 1, false, true, false);
        s.take(vec![d.clone()]);
        assert!(!s.stuck(&d));
        s.since.insert(1, Instant::now() - SETTLE * 2);
        s.take(vec![d.clone()]);
        assert!(s.stuck(&d));
        s.take(vec![dev("pad", 1, false, false, false)]);
        assert!(s.since.is_empty());
    }

    #[test]
    fn own_reading_wins_until_disconnect() {
        let mut s = State::default();
        s.readings.insert(1, Reading { percent: 55, ..Default::default() });
        s.take(vec![dev("pad", 1, false, true, true)]);
        assert_eq!(s.devices[0].battery, Some(55));
        s.take(vec![dev("pad", 1, false, false, false)]);
        assert_eq!((s.devices[0].battery, s.charge.last(1).map(|l| l.percent)), (None, Some(55)));
    }

    #[test]
    fn low_battery_is_reported_once() {
        let mut s = State { low_at: 20, ..Default::default() };
        let low = |connected| vec![Device { battery: Some(15), ..dev("pad", 1, false, connected, true) }];
        s.take(low(false));
        assert!(s.notices.is_empty());
        s.take(low(true));
        s.take(low(true));
        assert_eq!(s.notices, [low_notice("pad", 15)]);
        // The pad is put on charge, then taken off.
        s.readings.insert(1, Reading { percent: 15, charging: true, parts: vec![] });
        s.take(low(true));
        s.readings.clear();
        s.take(low(true));
        assert_eq!(s.notices.len(), 2);
    }

    #[test]
    fn trouble_goes_when_it_works() {
        let mut s = State::default();
        s.trouble.insert(1, "x".into());
        s.take(vec![dev("pad", 1, false, false, false)]);
        assert_eq!(s.trouble.len(), 1);
        s.take(vec![dev("pad", 1, false, true, true)]);
        assert!(s.trouble.is_empty());
    }

    #[test]
    fn found_list() {
        let mut s = State::default();
        s.take(vec![dev("mine", 1, false, true, true)]);
        for d in [dev("mine", 1, false, false, false), dev("", 2, true, false, false), dev("tv", 3, true, false, false), dev("tv", 3, false, false, false), dev("tv", 3, false, false, false)] {
            s.see(d);
        }
        assert_eq!(s.found.iter().map(|d| (d.addr, d.le)).collect::<Vec<_>>(), [(3, false)]);
        s.take(vec![dev("tv", 3, false, true, true)]);
        assert!(s.found.is_empty());
    }
}
