fn main() {
    // Build scripts run on the *host*, so `#[cfg(windows)]` here would mean "building on
    // Windows", and a cross-compiled vide.exe (scripts/release.sh on macOS) would silently ship
    // with no icon or version info. Ask Cargo which OS we are building *for* instead.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let ico_path = "../../resources/vide.ico";
        println!("cargo:rerun-if-changed={ico_path}");
        assert!(
            std::path::Path::new(ico_path).exists(),
            "{ico_path} is missing; vide.exe would ship without its icon"
        );
        let mut res = winresource::WindowsResource::new();
        res.set_icon(ico_path);
        res.set("ProductName", "vide");
        res.set("FileDescription", "vide");
        res.set("OriginalFilename", "vide.exe");
        // MSVC targets use rc.exe from the Windows SDK. GNU targets use windres: on a non-Windows
        // host that is `x86_64-w64-mingw32-windres` (Homebrew/apt `mingw-w64`), or set WINDRES.
        res.compile()
            .expect("failed to compile Windows icon resource (is windres / rc.exe installed?)");
    }
}
