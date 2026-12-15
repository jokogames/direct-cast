//! Gives the Windows program its icon: the logo, compiled in as a resource, so the executable, its
//! shortcut and the installer show it. Nothing to do for any other system, nor for the web.

fn main() {
    println!("cargo::rerun-if-changed=logo/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    winresource::WindowsResource::new()
        .set_icon("logo/icon.ico")
        .set("ProductName", "Direct Cast")
        .set("FileDescription", "Direct Cast")
        .set("CompanyName", "Joko Games")
        .compile()
        .expect("compiles the program's icon (needs the Windows SDK's rc.exe)");
}
