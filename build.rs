fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    tauri_winres::WindowsResource::new()
        .set_icon("assets/app.ico")
        .set("FileDescription", "VoicePet 语音桌宠")
        .set("ProductName", "VoicePet")
        .compile()
        .expect("Windows resource compiler");
}
