// Embeds the program icon and version info into lyrica.exe.
fn main() {
    println!("cargo:rerun-if-changed=assets/lyrica.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/lyrica.ico");
        res.set("ProductName", "Lyrica");
        res.set("FileDescription", "Lyrica – Lyrics-Overlay für Spotify");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon not embedded: {e}");
        }
    }
}
