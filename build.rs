fn main() {
    // Windows executable icon.
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        if std::path::Path::new("assets/icon.ico").is_file() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/icon.ico");
            res.compile().expect("failed to embed Windows icon");
        }
    }
}
