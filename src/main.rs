#![windows_subsystem = "windows"]
mod app;
mod autostart;
mod dock;
mod draw;
mod motion;
mod playback;
mod session;
mod snip;
mod store;
mod view;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().unwrap_or_default();
    if mode == "--self-check" {
        let report = dictapet_rust::run_self_check();
        let Some(path) = args.next() else {
            std::process::exit(2)
        };
        if std::fs::write(path, report.to_string()).is_err() {
            std::process::exit(2)
        }
        if report["ok"] != true {
            std::process::exit(1)
        }
        return;
    }
    if mode == "--capture" || mode == "--simulate-capture" {
        session::child(mode == "--simulate-capture");
        return;
    }
    if let Err(e) = app::run(
        mode == "--demo" || cfg!(feature = "offline-demo"),
        mode == "--autostart",
    ) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                std::ptr::null_mut(),
                draw::wide(e).as_ptr(),
                draw::wide("DictaPet").as_ptr(),
                16,
            );
        }
        std::process::exit(1)
    }
}
