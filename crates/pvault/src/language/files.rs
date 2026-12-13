// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT: &str = "en_us";
pub const MAX_PACKS: usize = 256;

pub fn normalize(locale: &str) -> String {
    locale.to_ascii_lowercase().replace('-', "_")
}

// Use the same filename rules for the bundled defaults and the server's lang directory.
pub fn discover(dir: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let io_error = |error: std::io::Error| format!("{}: {error}", dir.display());
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "json")
            || !entry.file_type().map_err(io_error)?.is_file()
        {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let locale = normalize(stem);
        if !locale
            .split('_')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            continue;
        }
        if let Some(previous) = files.insert(locale.clone(), path.clone()) {
            return Err(format!(
                "{} and {} both define {locale}",
                previous.display(),
                path.display()
            ));
        }
        if files.len() > MAX_PACKS {
            return Err(format!(
                "{} contains more than {MAX_PACKS} language packs",
                dir.display()
            ));
        }
    }
    Ok(files)
}
