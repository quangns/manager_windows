fn main() {
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        let mut r = winresource::WindowsResource::new();
        r.set("ProductName", "Manager Windows").set("FileDescription", "Manager Windows").set("LegalCopyright", "Nguyễn Sỹ Quang");
        r.set_icon("assets/app.ico").set_manifest_file("app.manifest");
        r.compile().expect("biên dịch tài nguyên exe");
        slint_build::compile_with_config("ui/main.slint", slint_build::CompilerConfiguration::new().with_style("fluent".into())).expect("biên dịch giao diện");
    }
}
