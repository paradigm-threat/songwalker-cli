//! Browser build of the CLI chip converters.

#[path = "../../src/spc/mod.rs"]
pub mod spc;
#[path = "../../src/chip_score/mod.rs"]
pub mod chip_score;

use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn convert_chip(bytes: &[u8], name: &str, song: u32, seconds: f64) -> Result<Vec<u8>, JsValue> {
    chip_score::convert_bytes(bytes, name, song as usize, play_seconds(seconds))
        .map(|converted| converted.archive)
        .map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub fn convert_chip_report(bytes: &[u8], name: &str, song: u32, seconds: f64) -> Result<String, JsValue> {
    let converted = chip_score::convert_bytes(bytes, name, song as usize, play_seconds(seconds))
        .map_err(|error| JsValue::from_str(&error))?;
    serde_json::to_string(&converted.report).map_err(|error| JsValue::from_str(&error.to_string()))
}

#[wasm_bindgen]
pub fn list_chip_songs(bytes: &[u8], name: &str) -> Result<String, JsValue> {
    chip_score::list_named(bytes, name)
        .map(|songs| songs.join("\n"))
        .map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub fn provide_isolated_voices(names: String, pcm: &[f32], lengths: &[u32]) -> Result<(), JsValue> {
    let labels: Vec<String> = names
        .split('\n')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    if labels.len() != lengths.len() {
        return Err(JsValue::from_str("Isolated voice names and lengths do not match"));
    }
    let mut offset = 0usize;
    let mut voices = Vec::new();
    for (label, length) in labels.into_iter().zip(lengths.iter().copied()) {
        let end = offset + length as usize;
        let slice = pcm
            .get(offset..end)
            .ok_or_else(|| JsValue::from_str("Isolated voice audio ended early"))?;
        voices.push((label, slice.to_vec()));
        offset = end;
    }
    chip_score::listen::provide_isolated_voices(voices);
    Ok(())
}

fn play_seconds(seconds: f64) -> Option<f64> {
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}
