//! Decodes a settings blob just enough to show a friendly summary on each card.
//! Decoding is read-only: the blob we push back to Riot is always the original bytes.

use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::Value;
use std::io::Read;

#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub sensitivity: Option<f64>,
    pub scoped: Option<f64>,
    pub crosshair_name: Option<String>,
    /// RGB 0-255 of the active crosshair's main color.
    pub crosshair_rgb: Option<(u8, u8, u8)>,
    pub setting_count: usize,
}

pub fn decode(data: &str) -> Result<Value> {
    let bytes = B64.decode(data.trim())?;
    let mut text = String::new();
    if flate2::read::DeflateDecoder::new(&bytes[..])
        .read_to_string(&mut text)
        .is_err()
    {
        text.clear();
        flate2::read::ZlibDecoder::new(&bytes[..]).read_to_string(&mut text)?;
    }
    Ok(serde_json::from_str(&text)?)
}

/// True when the blob decodes into a JSON object — a guard against pushing garbage.
pub fn is_valid(data: &str) -> bool {
    decode(data).map(|v| v.is_object()).unwrap_or(false)
}

fn find_setting<'a>(root: &'a Value, list: &str, suffix: &str) -> Option<&'a Value> {
    root.get(list)?.as_array()?.iter().find_map(|item| {
        let name = item.get("settingEnum")?.as_str()?;
        name.ends_with(suffix).then(|| item.get("value")).flatten()
    })
}

pub fn summarize(data: &str) -> Preview {
    let Ok(root) = decode(data) else {
        return Preview::default();
    };
    let mut p = Preview {
        sensitivity: find_setting(&root, "floatSettings", "::MouseSensitivity")
            .and_then(Value::as_f64),
        scoped: find_setting(&root, "floatSettings", "::MouseSensitivityZoomed")
            .and_then(Value::as_f64),
        ..Default::default()
    };

    if let Some(obj) = root.as_object() {
        p.setting_count = obj
            .values()
            .filter_map(Value::as_array)
            .map(Vec::len)
            .sum();
    }

    // Crosshair profiles are stored as a JSON string inside a string setting.
    if let Some(raw) =
        find_setting(&root, "stringSettings", "::SavedCrosshairProfileData").and_then(Value::as_str)
        && let Ok(xh) = serde_json::from_str::<Value>(raw)
    {
        let current = xh.get("currentProfile").and_then(Value::as_u64).unwrap_or(0) as usize;
        if let Some(profile) = xh
            .get("profiles")
            .and_then(Value::as_array)
            .and_then(|a| a.get(current).or_else(|| a.first()))
        {
            p.crosshair_name = profile
                .get("profileName")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|s| !s.trim().is_empty());
            let color = profile
                .pointer("/primary/colorCustom")
                .filter(|_| {
                    profile
                        .pointer("/primary/bUseCustomColor")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                })
                .or_else(|| profile.pointer("/primary/color"));
            if let Some(c) = color {
                let ch = |k: &str| c.get(k).and_then(Value::as_u64).map(|v| v.min(255) as u8);
                if let (Some(r), Some(g), Some(b)) = (ch("r"), ch("g"), ch("b")) {
                    p.crosshair_rgb = Some((r, g, b));
                }
            }
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    pub fn encode(json: &str) -> String {
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(json.as_bytes()).unwrap();
        B64.encode(e.finish().unwrap())
    }

    #[test]
    fn summarizes_riot_style_blob() {
        let xh = r#"{"currentProfile":1,"profiles":[{"profileName":"Default","primary":{"color":{"r":0,"g":255,"b":0,"a":255}}},{"profileName":"Ghe dot","primary":{"bUseCustomColor":true,"colorCustom":{"r":255,"g":0,"b":255,"a":255},"color":{"r":0,"g":255,"b":0,"a":255}}}]}"#;
        let json = serde_json::json!({
            "floatSettings": [
                {"settingEnum": "EAresFloatSettingName::MouseSensitivity", "value": 0.35},
                {"settingEnum": "EAresFloatSettingName::MouseSensitivityZoomed", "value": 1.0}
            ],
            "stringSettings": [
                {"settingEnum": "EAresStringSettingName::SavedCrosshairProfileData", "value": xh}
            ],
            "actionMappings": [{}, {}, {}]
        })
        .to_string();
        let blob = encode(&json);
        assert!(is_valid(&blob));
        let p = summarize(&blob);
        assert_eq!(p.sensitivity, Some(0.35));
        assert_eq!(p.scoped, Some(1.0));
        assert_eq!(p.crosshair_name.as_deref(), Some("Ghe dot"));
        assert_eq!(p.crosshair_rgb, Some((255, 0, 255)));
        assert_eq!(p.setting_count, 6);
    }

    #[test]
    fn rejects_garbage() {
        assert!(!is_valid("not base64 !!"));
        assert!(!is_valid(&B64.encode(b"definitely not deflate")));
    }
}
