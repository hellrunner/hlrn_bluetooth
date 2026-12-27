//! Made-up devices for `--demo`: for screenshots and for a safe look around.
use crate::engine::State;
use crate::model::{Device, Kind};

fn dev(addr: u64, name: &str, kind: Kind, connected: bool, battery: Option<u8>) -> Device {
    Device { id: addr.to_string(), addr, le: false, name: name.into(), kind, paired: true, connected, battery, input_ready: connected }
}

pub fn fill(s: &mut State) {
    s.ready = true;
    s.charge.note(&[dev(4, "", Kind::Mouse, true, Some(45))], crate::charge::now() - 7200);
    s.radio = Some(true);
    let mut stuck = dev(3, "Xbox Wireless Controller", Kind::Gamepad, false, None);
    stuck.connected = false;
    s.trouble.insert(3, "Не ответило. Проверь, что оно включено и не подключено к другому устройству. Если не помогло, нажми \"Починить\".".into());
    s.take(vec![
        dev(1, "DualSense Wireless Controller", Kind::Gamepad, true, None),
        dev(2, "WH-1000XM5", Kind::Headphones, true, Some(70)),
        stuck,
        dev(4, "MX Master 3S", Kind::Mouse, false, None),
    ]);
    for (a, n, k) in [(10, "Keychron K2", Kind::Keyboard), (11, "JBL Flip 6", Kind::Speaker), (12, "Samsung TV", Kind::Tv)] {
        s.see(dev(a, n, k, false, None));
    }
}
