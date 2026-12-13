// SPDX-License-Identifier: GPL-3.0-or-later

use std::{env, error::Error, fmt::Write, fs, path::Path};

#[path = "src/language/files.rs"]
mod files;

fn main() -> Result<(), Box<dyn Error>> {
    let dir = Path::new("../../assets/lang");
    println!("cargo::rerun-if-changed={}", dir.display());
    println!("cargo::rerun-if-changed=src/language/files.rs");
    let files = files::discover(dir)?;
    if !files.contains_key(files::DEFAULT) {
        return Err("missing default English language pack".into());
    }

    let mut source = String::from("const BUNDLED: &[(&str, &str)] = &[\n");
    for (locale, path) in files {
        println!("cargo::rerun-if-changed={}", path.display());
        let json = fs::read_to_string(path)?;
        writeln!(source, "    ({locale:?}, {json:?}),")?;
    }
    source.push_str("];\n");
    fs::write(
        Path::new(&env::var("OUT_DIR")?).join("languages.rs"),
        source,
    )?;
    Ok(())
}
