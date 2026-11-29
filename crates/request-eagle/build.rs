use std::{env, error::Error, fmt::Write as _, fs, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    // Windows takes the window, taskbar and file icons and the name in Task
    // Manager from the executable's resources.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let icon = "../../packaging/windows/request-eagle.ico";
        println!("cargo:rerun-if-changed={icon}");
        winresource::WindowsResource::new()
            .set_icon(icon)
            .set("FileDescription", "Request Eagle")
            .set("ProductName", "Request Eagle")
            .compile()
            .expect("Windows resources should compile");
    }

    generate_icons()
}

fn generate_icons() -> Result<(), Box<dyn Error>> {
    let icons_dir = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("assets/icons");
    println!("cargo:rerun-if-changed={}", icons_dir.display());

    let mut names = Vec::new();
    for entry in fs::read_dir(&icons_dir)? {
        let path = entry?.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("icon file name should be valid UTF-8")?;
            names.push(name.to_owned());
        }
    }
    names.sort();

    let mut generated = String::from("const LOCAL_ICONS: &[(&str, &[u8])] = &[\n");
    for name in names {
        let asset = format!("icons/{name}");
        let file = format!("/assets/icons/{name}");
        writeln!(
            generated,
            r#"    ({asset:?}, include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), {file:?}))),"#,
        )?;
    }
    generated.push_str("];\n");

    let out_dir = env::var("OUT_DIR")?;
    fs::write(Path::new(&out_dir).join("local_icons.rs"), generated)?;
    Ok(())
}
