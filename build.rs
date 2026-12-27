fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    tauri_winres::WindowsResource::new()
        .set_icon("assets/app.ico")
        // Native edit controls need common controls v6 for EM_SETCUEBANNER.
        .set_manifest(include_str!("assets/app.manifest"))
        .set("FileDescription", "VoicePet 语音桌宠")
        .set("ProductName", "VoicePet")
        .compile()
        .expect("Windows resource compiler");
}
