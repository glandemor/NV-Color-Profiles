fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() == "windows" {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon.ico");
        res.set("ProductName", "NV Color Profiles");
        res.set("FileDescription", "NV Color Profiles");
        res.set("CompanyName", "glandemor");
        res.set("LegalCopyright", "Copyright (c) 2026 glandemor");
        res.compile().expect("Failed to compile Windows resources");
    }
}
