use std::error::Error;
use std::path::Path;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=assets/veilx.ico");
    println!("cargo:rerun-if-changed=assets/veilx-logo.png");
    slint_build::compile("ui/island.slint")?;

    #[cfg(windows)]
    {
        let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.4.0".to_owned());
        let win_version = to_windows_quad_version(&pkg_version);
        let mut res = winresource::WindowsResource::new();
        if Path::new("assets/veilx.ico").exists() {
            res.set_icon("assets/veilx.ico");
        }
        res.set("ProductName", "VeilX");
        res.set("FileDescription", "VeilX Desktop Overlay");
        res.set("OriginalFilename", "VeilX.exe");
        res.set("FileVersion", &win_version);
        res.set("ProductVersion", &win_version);
        res.compile()?;
    }

    Ok(())
}

#[cfg(windows)]
fn to_windows_quad_version(semver: &str) -> String {
    let core = semver.split(['-', '+']).next().unwrap_or("0.4.0");
    let mut parts: Vec<&str> = core.split('.').take(4).collect();
    while parts.len() < 4 {
        parts.push("0");
    }
    parts.join(".")
}
