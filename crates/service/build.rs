fn main() {
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("../app/assets/app.ico");
        r.set("ProductName", "Manager Windows").set("FileDescription", "Manager Windows Service").set("LegalCopyright", "Nguyễn Sỹ Quang");
        r.compile().expect("biên dịch tài nguyên exe");
    }
}
