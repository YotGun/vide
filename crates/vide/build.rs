fn main() {
    #[cfg(windows)]
    {
        let ico_path = "../../resources/vide.ico";
        println!("cargo:rerun-if-changed={ico_path}");
        if std::path::Path::new(ico_path).exists() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon(ico_path);
            res.set("ProductName", "vide");
            res.set("FileDescription", "vide — Fast Native Media Viewer & Frame-Exact Trimmer");
            res.set("OriginalFilename", "vide.exe");
            res.compile().expect("failed to compile Windows icon resource");
        }
    }
}
