fn main() {
    // Give the Windows executable its icon and version info.
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/digirs.ico");
        res.set("ProductName", "DigiRS");
        res.set("FileDescription", "DigiRS digital-mode terminal");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the Windows icon: {e}");
        }
    }
    println!("cargo:rerun-if-changed=assets/digirs.ico");
}
