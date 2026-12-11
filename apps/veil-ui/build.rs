use std::error::Error;
use std::path::Path;

fn main() -> Result<(), Box<dyn Error>> {
    slint_build::compile("ui/island.slint")?;

    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/veilx.ico");
        let mut res = winresource::WindowsResource::new();
        if Path::new("assets/veilx.ico").exists() {
            res.set_icon("assets/veilx.ico");
        }
        res.set("ProductName", "VeilX");
        res.set("FileDescription", "VeilX Desktop Overlay");
        res.set("OriginalFilename", "VeilX.exe");
        res.set("FileVersion", "0.1.0.0");
        res.set("ProductVersion", "0.1.0.0");
        res.compile()?;
    }

    Ok(())
}
