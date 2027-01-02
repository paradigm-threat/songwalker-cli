//! Shared archive writer for register logs and isolated chip voices.

use super::write::{
    beat, digest, midi_from_hz, note_name, write_archive, Asset, CurvePoint, Note, SongArchive,
    VoiceScore,
};
use super::ConvertedSong;
use crate::spc::brr::wav_bytes;

const LISTEN_HZ: u32 = 16_000;

pub fn convert(
    bytes: &[u8],
    name: &str,
    song: usize,
    seconds: Option<f64>,
) -> Result<ConvertedSong, String> {
    let format = format_name(bytes, name);
    convert_logged(
        bytes,
        bytes,
        name,
        song,
        seconds,
        Vec::new(),
        vec![format!(
            "{format} notes were transcribed from isolated chip voices, not a register dump"
        )],
        &format,
    )
}

pub fn convert_logged(
    source_bytes: &[u8],
    play_bytes: &[u8],
    name: &str,
    song: usize,
    seconds: Option<f64>,
    mut voices: Vec<VoiceScore>,
    mut warnings: Vec<String>,
    format: &str,
) -> Result<ConvertedSong, String> {
    let track = (song + 1) as u32;
    let play = seconds
        .or_else(|| songwalker_core::chip::song_seconds(play_bytes, track).ok())
        .unwrap_or(20.0)
        .clamp(0.05, 600.0);
    if voices.iter().all(|voice| voice.notes.is_empty()) {
        voices = transcribe_voices(play_bytes, track, play)?;
        warnings.push("Isolated-voice transcription follows the chip render of each voice.".into());
    }
    warnings.push("Unmute the chip track to compare timing with the original file.".into());

    let (assets, presets, index_bytes) = base_library()?;
    let source_name = source_name(name, source_bytes);
    let archive_song = SongArchive {
        game: format.into(),
        song: format!("Song {}", song + 1),
        format: format.into(),
        source_name: source_name.clone(),
        source_bytes: source_bytes.to_vec(),
        song_index: song as u32,
        track,
        seconds: play,
        loop_seconds: None,
        library_alias: "Chip".into(),
        index_bytes: Some(index_bytes),
        assets,
        presets,
        voices,
        warnings,
        samples: serde_json::json!({}),
    };
    let (archive, report) = write_archive(&archive_song)?;
    Ok(ConvertedSong {
        archive,
        report,
        file_stem: super::safe_stem(name),
    })
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static PROVIDED_VOICES: std::cell::RefCell<Option<Vec<(String, Vec<f32>)>>> = const { std::cell::RefCell::new(None) };
}

/// Browser chip playback renders isolated voices and hands the audio to the converter.
#[cfg(target_arch = "wasm32")]
pub fn provide_isolated_voices(voices: Vec<(String, Vec<f32>)>) {
    PROVIDED_VOICES.with(|slot| *slot.borrow_mut() = Some(voices));
}

fn transcribe_voices(bytes: &[u8], track: u32, seconds: f64) -> Result<Vec<VoiceScore>, String> {
    let rendered = isolated_voices(bytes, track, seconds)?;
    let mut voices = Vec::new();
    for (index, (label, pcm)) in rendered.into_iter().enumerate() {
        let name = voice_id(&label, index);
        voices.push(transcribe_one(&name, &label, &pcm));
    }
    Ok(voices)
}

fn isolated_voices(bytes: &[u8], track: u32, seconds: f64) -> Result<Vec<(String, Vec<f32>)>, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (bytes, track, seconds);
        return PROVIDED_VOICES.with(|slot| {
            slot.borrow_mut()
                .take()
                .ok_or_else(|| "Isolated chip voices were not rendered before conversion".to_string())
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    songwalker_core::chip::render_isolated_voices(bytes, track, seconds, LISTEN_HZ)
}

fn transcribe_one(name: &str, label: &str, pcm: &[f32]) -> VoiceScore {
    let window = (LISTEN_HZ / 50) as usize;
    let mut voice = VoiceScore {
        name: name.into(),
        comment: format!("{label} transcribed from the isolated chip voice"),
        notes: Vec::new(),
        pitch_bend: Vec::new(),
        expression: Vec::new(),
    };
    let mut open: Option<(usize, u8)> = None;
    let mut frame = 0;
    while frame < pcm.len() {
        let end = (frame + window).min(pcm.len());
        let slice = &pcm[frame..end];
        let rms = (slice.iter().map(|sample| sample * sample).sum::<f32>() / slice.len().max(1) as f32).sqrt();
        let hz = estimate_hz(slice, LISTEN_HZ);
        let sounding = rms > 0.01;
        match (open, sounding, hz.and_then(midi_from_hz)) {
            (None, true, Some((midi, _))) => open = Some((frame, midi)),
            (Some((_, midi)), true, Some((next, cents))) => {
                voice.pitch_bend.push(CurvePoint {
                    beat: beat(frame as u64, LISTEN_HZ),
                    value: f64::from(next) + cents / 100.0 - f64::from(midi),
                });
                voice.expression.push(CurvePoint {
                    beat: beat(frame as u64, LISTEN_HZ),
                    value: f64::from(rms.min(1.0)),
                });
                if next.abs_diff(midi) > 1 {
                    close(&mut voice, open.take().unwrap(), frame, name);
                    open = Some((frame, next));
                }
            }
            (Some(_), false, _) | (Some(_), true, None) if rms <= 0.01 => {
                close(&mut voice, open.take().unwrap(), frame, name);
            }
            _ => {}
        }
        frame = end;
    }
    if let Some(note) = open {
        close(&mut voice, note, pcm.len(), name);
    }
    voice
}

fn close(voice: &mut VoiceScore, open: (usize, u8), frame: usize, instrument_voice: &str) {
    let start = beat(open.0 as u64, LISTEN_HZ);
    let instrument = if instrument_voice.contains("noise") || instrument_voice.contains("Noise") {
        "noise"
    } else if instrument_voice.contains("triangle") || instrument_voice.contains("Triangle") {
        "triangle"
    } else {
        "pulse"
    };
    voice.notes.push(Note {
        start,
        gate: (beat(frame as u64, LISTEN_HZ) - start).max(0.0001),
        name: note_name(open.1),
        velocity: 100,
        instrument: instrument.into(),
    });
}

fn estimate_hz(samples: &[f32], rate: u32) -> Option<f64> {
    if samples.len() < 64 {
        return None;
    }
    let mut best = 0.0;
    let mut best_lag = 0;
    let min_lag = (rate as usize / 2000).max(2);
    let max_lag = (rate as usize / 50).min(samples.len() / 2);
    for lag in min_lag..max_lag {
        let mut sum = 0.0;
        for index in 0..samples.len() - lag {
            sum += samples[index] * samples[index + lag];
        }
        if sum > best {
            best = sum;
            best_lag = lag;
        }
    }
    (best_lag > 0).then_some(f64::from(rate) / best_lag as f64)
}

fn voice_id(label: &str, index: usize) -> String {
    let cleaned: String = label
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch.to_ascii_lowercase() } else { '_' })
        .collect();
    let cleaned = cleaned.trim_matches('_').to_string();
    let cleaned = if cleaned.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        format!("voice_{cleaned}")
    } else {
        cleaned
    };
    if cleaned.is_empty() {
        format!("voice{}", index + 1)
    } else {
        cleaned
    }
}

fn base_library() -> Result<(Vec<Asset>, Vec<(String, String)>, Vec<u8>), String> {
    let mut assets = Vec::new();
    let mut presets = Vec::new();
    let mut entries = Vec::new();
    let mut integrity = serde_json::Map::new();
    for (constant, name, waveform) in [
        ("pulse", "Pulse", "square"),
        ("triangle", "Triangle", "triangle"),
    ] {
        let preset = serde_json::json!({
            "format": "songwalker-preset",
            "version": 1,
            "name": name,
            "node": { "type": "oscillator", "config": { "waveform": waveform } }
        });
        let bytes = serde_json::to_vec_pretty(&preset).map_err(|error| error.to_string())?;
        integrity.insert(format!("{constant}.json"), serde_json::Value::String(digest(&bytes)));
        entries.push(serde_json::json!({"type":"preset","name": name, "path": format!("{constant}.json")}));
        assets.push(Asset {
            path: format!("library/{constant}.json"),
            reference: format!("./library/{constant}.json"),
            bytes,
        });
        presets.push((constant.into(), name.into()));
    }
    let mut pcm = Vec::new();
    let mut lfsr = 1u16;
    for _ in 0..800 {
        let bit = (lfsr ^ (lfsr >> 1)) & 1;
        lfsr = (lfsr >> 1) | (bit << 14);
        pcm.push(if lfsr & 1 == 0 { 6000 } else { -6000 });
    }
    let wav = wav_bytes(&pcm, LISTEN_HZ)?;
    let wav_hash = digest(&wav);
    let preset = serde_json::json!({
        "format": "songwalker-preset",
        "version": 1,
        "name": "Noise",
        "node": {
            "type": "sampler",
            "config": {
                "oneShot": true,
                "zones": [{
                    "pitch": { "rootNote": 60, "fineTuneCents": 0, "fixedPitch": true },
                    "sampleRate": LISTEN_HZ,
                    "audio": { "type": "external", "path": "noise.wav", "codec": "wav", "sha256": wav_hash }
                }]
            }
        }
    });
    let preset_bytes = serde_json::to_vec_pretty(&preset).map_err(|error| error.to_string())?;
    integrity.insert("noise.json".into(), serde_json::Value::String(digest(&preset_bytes)));
    integrity.insert("noise.wav".into(), serde_json::Value::String(wav_hash));
    entries.push(serde_json::json!({"type":"preset","name":"Noise","path":"noise.json"}));
    assets.push(Asset {
        path: "library/noise.json".into(),
        reference: "./library/noise.json".into(),
        bytes: preset_bytes,
    });
    assets.push(Asset {
        path: "library/noise.wav".into(),
        reference: "./library/noise.wav".into(),
        bytes: wav,
    });
    presets.push(("noise".into(), "Noise".into()));
    let index = serde_json::json!({
        "format": "songwalker-index",
        "version": 1,
        "name": "Chip",
        "entries": entries,
        "integrity": integrity
    });
    Ok((
        assets,
        presets,
        serde_json::to_vec_pretty(&index).map_err(|error| error.to_string())?,
    ))
}

fn format_name(bytes: &[u8], name: &str) -> String {
    if bytes.starts_with(b"GBS") || name.ends_with(".gbs") {
        "GBS".into()
    } else if bytes.starts_with(b"HESM") || name.ends_with(".hes") {
        "HES".into()
    } else if name.ends_with(".kss") {
        "KSS".into()
    } else if name.ends_with(".sap") || bytes.starts_with(b"SAP") {
        "SAP".into()
    } else if name.ends_with(".ay") || bytes.starts_with(b"ZXAY") {
        "AY".into()
    } else if name.ends_with(".gym") || bytes.starts_with(b"GYMX") {
        "GYM".into()
    } else {
        "Chip".into()
    }
}

fn source_name(name: &str, bytes: &[u8]) -> String {
    let ext = if bytes.starts_with(b"GBS") {
        "gbs"
    } else if bytes.starts_with(b"HESM") {
        "hes"
    } else if bytes.starts_with(b"Vgm ") || bytes.starts_with(&[0x1f, 0x8b]) {
        "vgm"
    } else if name.ends_with(".kss") {
        "kss"
    } else if name.ends_with(".sap") {
        "sap"
    } else if name.ends_with(".ay") {
        "ay"
    } else if name.ends_with(".gym") {
        "gym"
    } else {
        "bin"
    };
    format!("song.{ext}")
}
