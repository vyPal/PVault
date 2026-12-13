// SPDX-License-Identifier: GPL-3.0-or-later

mod files;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Mutex;

use pumpkin_plugin_api::{command::CommandSender, common::Locale, i18n, player::Player};
use serde::de::{self, Deserializer, MapAccess, Visitor};
use tracing::warn;

use files::{DEFAULT, normalize};

include!(concat!(env!("OUT_DIR"), "/languages.rs"));

type Messages = BTreeMap<String, String>;
type Tables = BTreeMap<String, Messages>;
type Index = BTreeMap<String, BTreeMap<String, usize>>;

const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;
static ACTIVE: Mutex<Index> = Mutex::new(Index::new());

pub struct Language(Cow<'static, str>);

pub const ENGLISH: Language = Language(Cow::Borrowed(DEFAULT));

fn bundled() -> Result<Tables, String> {
    BUNDLED
        .iter()
        .map(|&(locale, json)| {
            let messages = parse(json.as_bytes()).map_err(|e| format!("{locale}.json: {e}"))?;
            Ok((locale.to_owned(), messages))
        })
        .collect()
}

pub fn install(folder: &str) -> Result<(), String> {
    let dir = Path::new(folder).join("lang");
    let tables = read(&dir, true).or_else(|error| {
        warn!("cannot load language directory, using bundled translations: {error}");
        bundled()
    })?;
    publish(tables)?;
    Ok(())
}

pub fn reload(dir: &Path) -> Result<usize, String> {
    publish(read(dir, false)?)
}

fn read(dir: &Path, startup: bool) -> Result<Tables, String> {
    if startup {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let files = files::discover(dir)?;
    let mut tables = bundled()?;
    if !startup {
        tables.retain(|locale, _| locale == DEFAULT);
    }

    let mut remaining = MAX_TOTAL_BYTES;
    for (locale, path) in &files {
        let mut messages = match read_messages(path, &mut remaining) {
            Ok(messages) => messages,
            Err(error) if startup => {
                warn!(
                    "cannot read {}, using fallback translations: {error}",
                    path.display()
                );
                continue;
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        // Only publish keys understood by this version of PVault.
        messages.retain(|key, _| tables[DEFAULT].contains_key(key));
        if locale == DEFAULT {
            tables.entry(locale.clone()).or_default().extend(messages);
        } else {
            tables.insert(locale.clone(), messages);
        }
    }
    if startup {
        let mut count = files.len();
        for &(locale, json) in BUNDLED {
            if files.contains_key(locale) {
                continue;
            }
            let path = dir.join(format!("{locale}.json"));
            if count >= files::MAX_PACKS || json.len() > remaining {
                warn!("no room for {}, using bundled translations", path.display());
                continue;
            }
            if let Err(error) =
                File::create_new(&path).and_then(|mut f| f.write_all(json.as_bytes()))
            {
                warn!("cannot write {}: {error}", path.display());
            }
            count += 1;
            remaining -= json.len();
        }
    }
    Ok(tables)
}

// Pumpkin merges translations without removing old keys. Reuse numbered entries in one
// namespace and expose only those referenced by the latest successful scan.
fn prepare(tables: Tables) -> Result<(Index, String), String> {
    let mut index = Index::new();
    let mut translations = BTreeMap::new();
    for (locale, messages) in tables {
        let mut keys = BTreeMap::new();
        for (key, value) in messages {
            let slot = translations.len();
            keys.insert(key, slot);
            translations.insert(slot, value);
        }
        index.insert(locale, keys);
    }
    let json = serde_json::to_string(&translations).map_err(|e| e.to_string())?;
    Ok((index, json))
}

fn publish(tables: Tables) -> Result<usize, String> {
    let (index, json) = prepare(tables)?;
    let mut active = ACTIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    i18n::load_translations("pvault", &json, Locale::EnUs);
    *active = index;
    Ok(active.len())
}

fn resolve(index: &Index, locale: &str, key: &str) -> Option<usize> {
    let family = locale.split_once('_').map(|(language, _)| language);
    [Some(locale), family, Some(DEFAULT)]
        .into_iter()
        .flatten()
        .find_map(|name| index.get(name)?.get(key).copied())
}

impl Language {
    pub fn for_player(player: &Player) -> Self {
        Self(Cow::Owned(normalize(&player.get_locale())))
    }

    pub fn for_sender(sender: &CommandSender) -> Self {
        sender
            .as_player()
            .as_ref()
            .map_or(ENGLISH, Self::for_player)
    }

    pub fn text(&self, key: &str) -> String {
        let active = ACTIVE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match resolve(&active, &self.0, key) {
            Some(slot) => i18n::translate(&format!("pvault:{slot}"), Locale::EnUs),
            None => key.to_owned(),
        }
    }

    pub fn format(&self, key: &str, args: &[(&str, &str)]) -> String {
        interpolate(&self.text(key), args)
    }
}

fn read_messages(path: &Path, remaining: &mut usize) -> io::Result<Messages> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "language file exceeds 256 KiB",
        ));
    }
    *remaining = remaining
        .checked_sub(bytes.len())
        .ok_or_else(|| io::Error::other("language files exceed 8 MiB in total"))?;
    parse(&bytes).map_err(io::Error::other)
}

// Inspect entries before serde_json can silently replace a duplicate key.
fn parse(bytes: &[u8]) -> serde_json::Result<Messages> {
    struct TranslationMap;

    impl<'de> Visitor<'de> for TranslationMap {
        type Value = Messages;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object containing string translations")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Messages, M::Error> {
            let mut messages = Messages::new();
            while let Some((key, value)) = map.next_entry::<String, String>()? {
                if messages.insert(key.to_lowercase(), value).is_some() {
                    return Err(de::Error::custom(format!(
                        "duplicate translation key {key}"
                    )));
                }
            }
            Ok(messages)
        }
    }

    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let messages = decoder.deserialize_map(TranslationMap)?;
    decoder.end()?;
    Ok(messages)
}

// Only substitute placeholders in the template, never in player names or currency symbols.
fn interpolate(template: &str, args: &[(&str, &str)]) -> String {
    let mut result = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((part, tail)) = rest.split_once('}') {
        if let Some((prefix, name)) = part.rsplit_once('{')
            && let Some((_, value)) = args.iter().find(|(key, _)| *key == name)
        {
            result.push_str(prefix);
            result.push_str(value);
        } else {
            result.push_str(part);
            result.push('}');
        }
        rest = tail;
    }
    result.push_str(rest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rescans_new_and_removed_translations_per_key() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let region = dir.path().join("fr-CA.json");
        let family = dir.path().join("fr.json");
        fs::write(
            dir.path().join("EN-us.json"),
            r#"{"balance.self":"default"}"#,
        )?;
        read(dir.path(), true)?;
        assert!(!dir.path().join("en_us.json").exists());

        let lookup = || -> Result<String, Box<dyn std::error::Error>> {
            let (index, json) = prepare(read(dir.path(), false)?)?;
            let values: Messages = serde_json::from_str(&json)?;
            let slot =
                resolve(&index, &normalize("FR_ca"), "balance.self").ok_or("missing balance")?;
            Ok(values[&slot.to_string()].clone())
        };
        fs::write(&family, r#"{"balance.self":"general"}"#)?;
        fs::write(&region, r#"{"Balance.Self":"regional"}"#)?;
        assert_eq!(lookup()?, "regional");
        fs::write(&region, "{}")?;
        assert_eq!(lookup()?, "general");
        fs::remove_file(family)?;
        assert_eq!(lookup()?, "default");
        Ok(())
    }

    #[test]
    fn invalid_reload_reports_the_file_and_never_rewrites_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("fr-FR.json");
        for contents in [
            "{",
            r#"{"pay.self":1}"#,
            r#"{"pay.self":"a","Pay.Self":"b"}"#,
            r#"{"pay.self":"a","pay.self":"b"}"#,
        ] {
            fs::write(&file, contents)?;
            let error = read(dir.path(), false)
                .err()
                .ok_or("invalid file accepted")?;
            assert!(error.contains("fr-FR.json"));
            assert_eq!(fs::read_to_string(&file)?, contents);
        }
        fs::write(&file, "{}")?;
        fs::write(dir.path().join("fr_fr.json"), "{}")?;
        let error = read(dir.path(), false)
            .err()
            .ok_or("duplicate locale accepted")?;
        assert!(error.contains("fr_fr.json") && error.contains("fr-FR.json"));
        Ok(())
    }

    #[test]
    fn startup_does_not_make_a_full_directory_unreloadable()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        for n in 0..files::MAX_PACKS {
            fs::write(dir.path().join(format!("lang_{n}.json")), "{}")?;
        }
        read(dir.path(), true)?;
        read(dir.path(), false)?;
        Ok(())
    }

    #[test]
    fn interpolation_preserves_inserted_values_and_unknown_placeholders() {
        let message = interpolate(
            "{player} 收到 {amount}，{player} {unknown}",
            &[("player", "A{amount}"), ("amount", "{player}5.00")],
        );
        assert_eq!(message, "A{amount} 收到 {player}5.00，A{amount} {unknown}");
    }

    #[test]
    fn bundled_translations_use_the_same_keys_and_placeholders() -> Result<(), String> {
        fn placeholders(text: &str) -> Vec<&str> {
            let mut names: Vec<_> = text
                .split('{')
                .skip(1)
                .filter_map(|part| part.split_once('}').map(|(name, _)| name))
                .collect();
            names.sort_unstable();
            names
        }

        let tables = bundled()?;
        let english = &tables[DEFAULT];
        for (locale, messages) in &tables {
            assert!(english.keys().eq(messages.keys()), "{locale}");
            for (key, text) in english {
                assert_eq!(
                    placeholders(text),
                    placeholders(&messages[key]),
                    "{locale}: {key}"
                );
            }
        }
        Ok(())
    }
}
