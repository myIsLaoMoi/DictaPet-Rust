#![windows_subsystem = "windows"]
mod app;
mod autostart;
mod diagnostics;
mod dock;
mod draw;
mod lxmusic;
mod motion;
mod playback;
mod session;
mod snip;
mod store;
mod view;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().unwrap_or_default();
    diagnostics::init();
    if mode == "--capture" || mode == "--simulate-capture" {
        if let Some(task) = args.next().and_then(|arg| arg.to_str()?.parse().ok()) {
            diagnostics::attach(task);
        }
        session::child(mode == "--simulate-capture");
        return;
    }
    let demo = mode == "--demo" || cfg!(feature = "offline-demo");
    let autostart = mode == "--autostart";
    log::info!(
        "startup version={} demo={demo} autostart={autostart} self_check={}",
        env!("CARGO_PKG_VERSION"),
        mode == "--self-check"
    );
    if mode == "--self-check" {
        let report = dictapet_rust::run_self_check();
        log::info!(
            "self_check devices={} assets_ok={} ok={}",
            report["audio_input_device_count"],
            report["assets_ok"],
            report["ok"]
        );
        let Some(path) = args.next() else {
            log::error!("self_check missing_output");
            std::process::exit(2)
        };
        if let Err(e) = std::fs::write(path, report.to_string()) {
            log::error!("self_check write_failed kind={:?}", e.kind());
            std::process::exit(2)
        }
        if report["ok"] != true {
            std::process::exit(1)
        }
        return;
    }
    if let Err(e) = app::run(demo, autostart) {
        log::error!("application failed reason={e}");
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
    log::info!("shutdown");
}
