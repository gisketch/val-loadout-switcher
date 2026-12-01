//! Profiles, backups and app state on disk (%APPDATA%\Loadout).

use anyhow::{Context as _, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64URL};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::PathBuf,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    /// Avatar hue, 0.0..1.0
    pub hue: f32,
    pub created: i64,
    pub updated: i64,
    /// Cloud settings blob, exactly as Riot returned it.
    pub settings: String,
    /// Contents of GameUserSettings.ini (graphics), if captured.
    #[serde(default)]
    pub graphics_ini: Option<String>,
    #[serde(default)]
    pub captured_from: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppState {
    /// puuid -> id of the profile last applied (or captured) on that account
    #[serde(default)]
    pub wearing: HashMap<String, String>,
    #[serde(default = "yes")]
    pub include_graphics: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Backup {
    pub puuid: String,
    pub account: String,
    pub taken_at: i64,
    pub settings: String,
    #[serde(default)]
    pub graphics_ini: Option<String>,
    /// What the account was wearing before the switch.
    #[serde(default)]
    pub was_wearing: Option<String>,
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn new_id() -> String {
    format!(
        "{:x}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    )
}

pub fn root() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Loadout")
}

fn dir(name: &str) -> Result<PathBuf> {
    let d = root().join(name);
    fs::create_dir_all(&d).with_context(|| format!("Couldn't create {}", d.display()))?;
    Ok(d)
}

pub fn backups_dir() -> PathBuf {
    root().join("backups")
}

fn write_json<T: Serialize>(path: PathBuf, value: &T) -> Result<()> {
    // write-then-rename so a crash never leaves a half-written file
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Profiles

pub fn load_profiles() -> Vec<Profile> {
    let Ok(d) = dir("profiles") else {
        return vec![];
    };
    let mut out: Vec<Profile> = fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect();
    out.sort_by_key(|p| p.created);
    out
}

pub fn save_profile(p: &Profile) -> Result<()> {
    write_json(dir("profiles")?.join(format!("{}.json", p.id)), p)
}

pub fn delete_profile(id: &str) -> Result<()> {
    let path = dir("profiles")?.join(format!("{id}.json"));
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// State

pub fn load_state() -> AppState {
    fs::read(root().join("state.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(AppState {
            include_graphics: true,
            ..Default::default()
        })
}

pub fn save_state(s: &AppState) -> Result<()> {
    fs::create_dir_all(root())?;
    write_json(root().join("state.json"), s)
}

// ---------------------------------------------------------------------------
// Backups (a stack per account; Undo pops the newest)

const KEEP_BACKUPS: usize = 25;

fn backup_files(puuid: &str) -> Vec<PathBuf> {
    let prefix = format!("{puuid}_");
    let mut files: Vec<PathBuf> = fs::read_dir(backups_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".json"))
        })
        .collect();
    files.sort();
    files
}

pub fn save_backup(b: &Backup) -> Result<()> {
    let d = dir("backups")?;
    let millis = chrono::Utc::now().timestamp_millis();
    write_json(d.join(format!("{}_{millis:015}.json", b.puuid)), b)?;
    let files = backup_files(&b.puuid);
    if files.len() > KEEP_BACKUPS {
        for old in &files[..files.len() - KEEP_BACKUPS] {
            let _ = fs::remove_file(old);
        }
    }
    Ok(())
}

pub fn latest_backup(puuid: &str) -> Option<(PathBuf, Backup)> {
    let path = backup_files(puuid).pop()?;
    let b = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
    Some((path, b))
}

// ---------------------------------------------------------------------------
// Share codes: "LOADOUT1." + base64url(deflate(json))

const SHARE_PREFIX: &str = "LOADOUT1.";

#[derive(Serialize, Deserialize)]
struct Shared {
    name: String,
    hue: f32,
    settings: String,
    #[serde(default)]
    graphics_ini: Option<String>,
}

pub fn share_code(p: &Profile) -> Result<String> {
    let json = serde_json::to_vec(&Shared {
        name: p.name.clone(),
        hue: p.hue,
        settings: p.settings.clone(),
        graphics_ini: p.graphics_ini.clone(),
    })?;
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(&json)?;
    Ok(format!("{SHARE_PREFIX}{}", B64URL.encode(enc.finish()?)))
}

pub fn parse_share_code(text: &str) -> Result<Profile> {
    let text = text.trim();
    let body = text
        .strip_prefix(SHARE_PREFIX)
        .ok_or_else(|| anyhow!("Your clipboard doesn't contain a Loadout share code."))?;
    let bytes = B64URL
        .decode(body.trim())
        .map_err(|_| anyhow!("That share code looks cut off."))?;
    let mut json = Vec::new();
    flate2::read::DeflateDecoder::new(&bytes[..])
        .read_to_end(&mut json)
        .map_err(|_| anyhow!("That share code looks cut off."))?;
    let s: Shared = serde_json::from_slice(&json).map_err(|_| anyhow!("That share code is damaged."))?;
    if !crate::preview::is_valid(&s.settings) {
        bail!("That share code doesn't contain valid VALORANT settings.");
    }
    let t = now();
    Ok(Profile {
        id: new_id(),
        name: s.name,
        hue: s.hue,
        created: t,
        updated: t,
        settings: s.settings,
        graphics_ini: s.graphics_ini,
        captured_from: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_code_round_trip() {
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(br#"{"floatSettings":[]}"#).unwrap();
        let settings = base64::engine::general_purpose::STANDARD.encode(e.finish().unwrap());
        let p = Profile {
            id: "x".into(),
            name: "Ghe".into(),
            hue: 0.47,
            created: 1,
            updated: 1,
            settings: settings.clone(),
            graphics_ini: Some("[ScalabilityGroups]\nsg.ShadowQuality=0".into()),
            captured_from: None,
        };
        let code = share_code(&p).unwrap();
        assert!(code.starts_with("LOADOUT1."));
        let back = parse_share_code(&format!("  {code}\n")).unwrap();
        assert_eq!(back.name, "Ghe");
        assert_eq!(back.settings, settings);
        assert_eq!(back.graphics_ini, p.graphics_ini);
        assert_ne!(back.id, "x");
        assert!(parse_share_code("hello").is_err());
        assert!(parse_share_code("LOADOUT1.@@@").is_err());
    }
}
