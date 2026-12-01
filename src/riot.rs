//! Talks to the Riot Client that is running on this PC.
//!
//! The Riot Client exposes a local HTTPS API (credentials live in its lockfile).
//! From it we get an access token for the signed-in account, and with that token we
//! read / write the account's cloud-synced VALORANT settings ("Ares.PlayerSettings").
//! Nothing here touches the game process or its memory.

use anyhow::{Context as _, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc, time::Duration};

const PREFS_HOST: &str = "https://player-preferences-usw2.pp.sgp.pvp.net";
const SETTINGS_TYPE: &str = "Ares.PlayerSettings";
const VALORANT_PROCESSES: &[&str] = &["VALORANT-Win64-Shipping.exe", "VALORANT.exe"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lockfile {
    pub port: u16,
    pub password: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub puuid: String,
    pub game_name: String,
    pub tag_line: String,
}

impl Identity {
    pub fn display(&self) -> String {
        if self.game_name.is_empty() {
            "Signed-in account".to_string()
        } else if self.tag_line.is_empty() {
            self.game_name.clone()
        } else {
            format!("{}#{}", self.game_name, self.tag_line)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Session {
    pub puuid: String,
    pub access_token: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientState {
    NotRunning,
    SignedOut,
    SignedIn(Identity),
}

#[derive(Clone, Debug)]
pub struct Probe {
    pub client: ClientState,
    pub valorant_running: bool,
}

// ---------------------------------------------------------------------------
// Lockfile + local API

fn lockfile_path() -> Option<PathBuf> {
    Some(
        dirs::data_local_dir()?
            .join("Riot Games")
            .join("Riot Client")
            .join("Config")
            .join("lockfile"),
    )
}

pub fn read_lockfile() -> Option<Lockfile> {
    let text = std::fs::read_to_string(lockfile_path()?).ok()?;
    // name:pid:port:password:protocol
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() < 5 {
        return None;
    }
    Some(Lockfile {
        port: parts[2].parse().ok()?,
        password: parts[3].to_string(),
    })
}

fn local_agent() -> ureq::Agent {
    // The Riot Client serves a self-signed certificate on 127.0.0.1 only.
    let tls = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .build()
        .expect("TLS init");
    ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout(Duration::from_secs(4))
        .build()
}

fn remote_agent() -> ureq::Agent {
    let tls = native_tls::TlsConnector::new().expect("TLS init");
    ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout(Duration::from_secs(12))
        .build()
}

fn local_get(lf: &Lockfile, path: &str) -> std::result::Result<ureq::Response, ureq::Error> {
    let auth = B64.encode(format!("riot:{}", lf.password));
    local_agent()
        .get(&format!("https://127.0.0.1:{}{}", lf.port, path))
        .set("Authorization", &format!("Basic {auth}"))
        .call()
}

enum SessionError {
    ClientUnreachable,
    NotSignedIn,
}

fn try_session(lf: &Lockfile) -> std::result::Result<Session, SessionError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Token {
        access_token: String,
        subject: String,
    }
    match local_get(lf, "/entitlements/v1/token") {
        Ok(resp) => match resp.into_json::<Token>() {
            Ok(t) if !t.access_token.is_empty() => Ok(Session {
                puuid: t.subject,
                access_token: t.access_token,
            }),
            _ => Err(SessionError::NotSignedIn),
        },
        Err(ureq::Error::Status(..)) => Err(SessionError::NotSignedIn),
        Err(ureq::Error::Transport(_)) => Err(SessionError::ClientUnreachable),
    }
}

fn fetch_identity(lf: &Lockfile, puuid: &str) -> Identity {
    let mut id = Identity {
        puuid: puuid.to_string(),
        game_name: String::new(),
        tag_line: String::new(),
    };
    let field = |v: &serde_json::Value, keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|k| v.get(*k).and_then(|x| x.as_str()))
            .map(str::to_string)
            .filter(|s| !s.is_empty())
    };
    for path in ["/player-account/aliases/v1/active", "/chat/v1/session"] {
        if let Ok(resp) = local_get(lf, path)
            && let Ok(v) = resp.into_json::<serde_json::Value>()
            && let Some(name) = field(&v, &["game_name", "gameName"])
        {
            id.game_name = name;
            id.tag_line = field(&v, &["tag_line", "game_tag", "tagLine"]).unwrap_or_default();
            break;
        }
    }
    id
}

/// Cheap status check used by the UI poller. Only local calls, no internet traffic.
pub fn probe(previous: Option<&Identity>) -> Probe {
    let valorant_running = is_valorant_running();
    let client = match read_lockfile() {
        None => ClientState::NotRunning,
        Some(lf) => match try_session(&lf) {
            Err(SessionError::ClientUnreachable) => ClientState::NotRunning,
            Err(SessionError::NotSignedIn) => ClientState::SignedOut,
            Ok(s) => match previous {
                Some(p) if p.puuid == s.puuid && !p.game_name.is_empty() => {
                    ClientState::SignedIn(p.clone())
                }
                _ => ClientState::SignedIn(fetch_identity(&lf, &s.puuid)),
            },
        },
    };
    Probe {
        client,
        valorant_running,
    }
}

/// Fresh token + identity for the account currently signed in to the Riot Client.
pub fn connect() -> Result<(Session, Identity)> {
    let lf = read_lockfile()
        .ok_or_else(|| anyhow!("The Riot Client isn't open. Open it and sign in first."))?;
    let session = match try_session(&lf) {
        Ok(s) => s,
        Err(SessionError::ClientUnreachable) => {
            bail!("Couldn't reach the Riot Client. Try reopening it.")
        }
        Err(SessionError::NotSignedIn) => bail!("Nobody is signed in to the Riot Client yet."),
    };
    let identity = fetch_identity(&lf, &session.puuid);
    Ok((session, identity))
}

// ---------------------------------------------------------------------------
// Cloud settings

fn describe(err: ureq::Error) -> anyhow::Error {
    match err {
        ureq::Error::Status(401 | 403, _) => {
            anyhow!("Riot rejected the session. Sign out and back in to the Riot Client.")
        }
        ureq::Error::Status(code, _) => anyhow!("Riot's settings server answered with error {code}."),
        ureq::Error::Transport(t) => anyhow!("Couldn't reach Riot's settings server ({t})."),
    }
}

/// Returns the account's settings blob exactly as Riot stores it (base64 of deflated JSON).
pub fn fetch_settings(session: &Session) -> Result<String> {
    let resp = remote_agent()
        .get(&format!(
            "{PREFS_HOST}/playerPref/v3/getPreference/{SETTINGS_TYPE}"
        ))
        .set("Authorization", &format!("Bearer {}", session.access_token))
        .call()
        .map_err(describe)?;
    let v: serde_json::Value = resp.into_json().context("Unexpected reply from Riot")?;
    v.get("data")
        .and_then(|d| d.as_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("This account has no saved settings yet. Launch VALORANT on it once."))
}

pub fn push_settings(session: &Session, data: &str) -> Result<()> {
    remote_agent()
        .put(&format!("{PREFS_HOST}/playerPref/v3/savePreference"))
        .set("Authorization", &format!("Bearer {}", session.access_token))
        .send_json(serde_json::json!({ "type": SETTINGS_TYPE, "data": data }))
        .map_err(describe)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Local (per-PC) graphics file

pub fn graphics_ini_path(puuid: &str) -> Option<PathBuf> {
    let base = dirs::data_local_dir()?
        .join("VALORANT")
        .join("Saved")
        .join("Config");
    let needle = puuid.to_lowercase();
    std::fs::read_dir(base).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !name.starts_with(&needle) {
            return None;
        }
        let ini = entry.path().join("Windows").join("GameUserSettings.ini");
        ini.exists().then_some(ini)
    })
}

// ---------------------------------------------------------------------------
// Process detection (Toolhelp snapshot — no console windows, no child processes)

#[cfg(windows)]
pub fn is_valorant_running() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if VALORANT_PROCESSES
                    .iter()
                    .any(|p| name.eq_ignore_ascii_case(p))
                {
                    found = true;
                    break;
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

#[cfg(not(windows))]
pub fn is_valorant_running() -> bool {
    false
}
