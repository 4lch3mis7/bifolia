fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../../assets/bifolia.ico");
        if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("../../assets/bifolia.ico");
            res.set("ProductName", "Bifolia");
            res.set(
                "FileDescription",
                "Local-only, privacy-first 3D PDF book reader",
            );
            if let Err(err) = res.compile() {
                println!("cargo:warning=failed to compile Windows resources: {err}");
            }
        }
    }
}
