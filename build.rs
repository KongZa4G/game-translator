// Embeds icon.ico into the exe (file icon in Explorer/shortcuts) and as resource #1 for the tray icon.
fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon.ico");
        res.set("ProductName", "Game Translator");
        res.set("FileDescription", "Game Translator");
        if let Err(e) = res.compile() {
            // Don't fail the whole build over the icon.
            println!("cargo:warning=could not embed icon: {e}");
        }
    }
}
