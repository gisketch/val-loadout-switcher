//! The three things Loadout actually does: capture, apply, undo.
//! All functions block (network + disk) and are run on GPUI's background executor.

use crate::{preview, riot, store};
use anyhow::{Result, anyhow, bail};
use std::fs;

pub struct Captured {
    pub puuid: String,
    pub account: String,
    pub settings: String,
    pub graphics_ini: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Graphics {
    Applied,
    Off,
    NotInProfile,
    NoLocalFolder,
}

pub struct Applied {
    pub puuid: String,
    pub account: String,
    pub graphics: Graphics,
}

fn ensure_game_closed() -> Result<()> {
    if riot::is_valorant_running() {
        bail!("Close VALORANT first. It saves its own settings when it exits and would undo the switch.");
    }
    Ok(())
}

pub fn capture() -> Result<Captured> {
    let (session, identity) = riot::connect()?;
    let settings = riot::fetch_settings(&session)?;
    if !preview::is_valid(&settings) {
        bail!("Riot sent settings Loadout can't read. Nothing was saved.");
    }
    let graphics_ini =
        riot::graphics_ini_path(&session.puuid).and_then(|p| fs::read_to_string(p).ok());
    Ok(Captured {
        puuid: session.puuid,
        account: identity.display(),
        settings,
        graphics_ini,
    })
}

pub fn apply(
    profile: &store::Profile,
    include_graphics: bool,
    was_wearing: Option<String>,
) -> Result<Applied> {
    ensure_game_closed()?;
    if !preview::is_valid(&profile.settings) {
        bail!("This profile's saved data is damaged, so it wasn't applied.");
    }
    let (session, identity) = riot::connect()?;

    // 1. Back up what's on the account right now so Undo can restore it.
    let current = riot::fetch_settings(&session).ok();
    let ini_path = riot::graphics_ini_path(&session.puuid);
    let current_ini = ini_path.as_ref().and_then(|p| fs::read_to_string(p).ok());
    if let Some(settings) = current {
        store::save_backup(&store::Backup {
            puuid: session.puuid.clone(),
            account: identity.display(),
            taken_at: store::now(),
            settings,
            graphics_ini: current_ini,
            was_wearing,
        })
        .map_err(|e| anyhow!("Couldn't save a backup, so nothing was changed ({e})."))?;
    }

    // 2. Push the profile's cloud settings.
    riot::push_settings(&session, &profile.settings)?;

    // 3. Graphics live in a local file per account.
    let graphics = match (include_graphics, &profile.graphics_ini, &ini_path) {
        (false, _, _) => Graphics::Off,
        (true, None, _) => Graphics::NotInProfile,
        (true, Some(_), None) => Graphics::NoLocalFolder,
        (true, Some(ini), Some(path)) => {
            fs::write(path, ini)?;
            Graphics::Applied
        }
    };

    Ok(Applied {
        puuid: session.puuid,
        account: identity.display(),
        graphics,
    })
}

pub struct Restored {
    pub puuid: String,
    pub account: String,
    pub was_wearing: Option<String>,
}

pub fn undo() -> Result<Restored> {
    ensure_game_closed()?;
    let (session, identity) = riot::connect()?;
    let (path, backup) = store::latest_backup(&session.puuid)
        .ok_or_else(|| anyhow!("There's nothing to undo on this account yet."))?;
    riot::push_settings(&session, &backup.settings)?;
    if let (Some(ini), Some(p)) = (&backup.graphics_ini, riot::graphics_ini_path(&session.puuid)) {
        let _ = fs::write(p, ini);
    }
    let _ = fs::remove_file(path);
    Ok(Restored {
        puuid: session.puuid,
        account: identity.display(),
        was_wearing: backup.was_wearing,
    })
}
