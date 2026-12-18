//! Embeds the ObserverDL Windows icon and clean PE version metadata into
//! `observerdl.exe` so Explorer, Start Menu, desktop shortcuts, and the taskbar
//! show the Observer OS brand mark instead of a generic executable icon.

fn main() {
    println!("cargo:rerun-if-changed=assets/observerdl.ico");
    println!("cargo:rerun-if-changed=assets/observerdl-256.png");

    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/observerdl.ico");
        resource.set("ProductName", "ObserverDL");
        resource.set("FileDescription", "ObserverDL Desktop Download Manager");
        resource.set("CompanyName", "Crvzs");
        resource.set("LegalCopyright", "MIT License");
        resource.set("OriginalFilename", "observerdl.exe");
        resource.set("ProductVersion", env!("CARGO_PKG_VERSION"));
        resource.set("FileVersion", env!("CARGO_PKG_VERSION"));
        resource
            .compile()
            .expect("failed to embed ObserverDL Windows icon and version resources");
    }
}
