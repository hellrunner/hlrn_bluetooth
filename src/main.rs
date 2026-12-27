#![windows_subsystem = "windows"]
mod bt;
mod charge;
mod demo;
mod engine;
mod model;
mod popup;
mod power;
mod settings;
mod sys;
mod theme;
mod tray;
mod ui;

use ui::Page;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (demo, page, hidden) = match args[..] {
        [] => (false, Page::Devices, false),
        // From autostart: straight to the tray.
        ["--hidden"] => (false, Page::Devices, true),
        ["--demo"] => (true, Page::Devices, false),
        ["--demo", "add"] => (true, Page::Add, false),
        ["--demo", "settings"] => (true, Page::Settings, false),
        // For checks: what the program sees, without a window.
        ["--list"] => {
            sys::init_thread();
            match bt::paired().map(|l| serde_json::to_string_pretty(&l)) {
                Ok(Ok(s)) => println!("{s}"),
                Ok(Err(e)) => println!("error: {e}"),
                Err(e) => println!("error: {e}"),
            }
            return Ok(());
        }
        // How each connected device is asked for its battery, and what it said.
        ["--battery"] => {
            sys::init_thread();
            let tree = sys::Tree::read();
            for d in bt::paired().unwrap_or_default().iter().filter(|d| d.connected) {
                let way = power::Way::of(d, &tree);
                println!("{}: Windows {:?}, {way:?} -> {:?}", d.name, d.battery, way.map(|w| w.read(d, false)));
            }
            return Ok(());
        }
        _ => {
            println!("--hidden | --list | --battery | --demo [add|settings]");
            return Ok(());
        }
    };
    if !demo && tray::show_running_copy() {
        return Ok(());
    }
    let mut view = eframe::egui::ViewportBuilder::default()
        .with_inner_size(ui::SIZE)
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_icon(theme::icon());
    if !demo {
        // The window must be painted once before it can move to its corner or hide, so that happens off the screen.
        view = view.with_position([-30000.0, -30000.0]).with_taskbar(false);
    }
    let options = eframe::NativeOptions { viewport: view, ..Default::default() };
    let result = eframe::run_native("hlrn_bluetooth", options, Box::new(move |cc| Ok(Box::new(ui::App::new(cc, demo, page, hidden)))));
    tray::remove();
    if let Err(e) = &result {
        // There is no console, so without this the program would just not appear.
        sys::show_error(&format!("Окно не открылось. Скорее всего, нужен свежий драйвер видеокарты (OpenGL 2.0 или новее).\n\n{e}"));
    }
    result
}
