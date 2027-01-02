//! Shared Songwalker archive for a converted chip song.

use serde::Serialize;
use sha2::{Digest, Sha256};
use songwalker_core::archive::Builder;

pub const CONVERTER_VERSION: &str = "game-music-2";
const SOURCE_LIMIT: usize = 256 * 1024;
const ARCHIVE_LIMIT: usize = 5_000_000;

#[derive(Clone, Debug)]
pub struct CurvePoint {
    pub beat: f64,
    pub value: f64,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub start: f64,
    pub gate: f64,
    pub name: String,
    pub velocity: u8,
    pub instrument: String,
}

#[derive(Clone, Debug)]
pub struct VoiceScore {
    pub name: String,
    pub comment: String,
    pub notes: Vec<Note>,
    pub pitch_bend: Vec<CurvePoint>,
    pub expression: Vec<CurvePoint>,
}

#[derive(Clone, Debug)]
pub struct Asset {
    pub path: String,
    pub reference: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConversionReport {
    pub converter: String,
    pub format: String,
    pub game: String,
    pub song: String,
    pub source_file: String,
    pub source_sha256: String,
    pub song_index: u32,
    pub track: u32,
    pub seconds: f64,
    pub loop_seconds: Option<f64>,
    pub note_events: usize,
    pub voices: Vec<String>,
    pub warnings: Vec<String>,
    pub samples: serde_json::Value,
}

pub struct SongArchive {
    pub game: String,
    pub song: String,
    pub format: String,
    pub source_name: String,
    pub source_bytes: Vec<u8>,
    pub song_index: u32,
    pub track: u32,
    pub seconds: f64,
    pub loop_seconds: Option<f64>,
    pub library_alias: String,
    pub index_bytes: Option<Vec<u8>>,
    pub assets: Vec<Asset>,
    pub presets: Vec<(String, String)>,
    pub voices: Vec<VoiceScore>,
    pub warnings: Vec<String>,
    pub samples: serde_json::Value,
}

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn beat(sample: u64, rate: u32) -> f64 {
    sample as f64 / f64::from(rate.max(1)) * 2.0
}

pub fn note_name(midi: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let midi = midi.min(127);
    format!("{}{}", NAMES[(midi % 12) as usize], i16::from(midi) / 12 - 1)
}

pub fn midi_from_hz(hz: f64) -> Option<(u8, f64)> {
    if !hz.is_finite() || hz < 8.0 || hz > 12_500.0 {
        return None;
    }
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let rounded = midi.round().clamp(0.0, 127.0);
    Some((rounded as u8, (midi - rounded) * 100.0))
}

pub fn thin_curve(points: Vec<CurvePoint>, limit: usize) -> Vec<CurvePoint> {
    let mut kept: Vec<CurvePoint> = Vec::new();
    for point in points {
        if !point.beat.is_finite() || !point.value.is_finite() || point.beat < 0.0 {
            continue;
        }
        if let Some(last) = kept.last() {
            if point.beat <= last.beat + 0.0000005 {
                continue;
            }
            if (point.value - last.value).abs() < 0.01 && point.beat - last.beat < 0.02 {
                continue;
            }
        }
        kept.push(point);
    }
    if kept.len() > limit {
        let stride = kept.len().div_ceil(limit);
        let last = kept.last().cloned();
        kept = kept.into_iter().step_by(stride).collect();
        if let (Some(last), Some(current)) = (last, kept.last()) {
            if current.beat < last.beat {
                kept.push(last);
            }
        }
    }
    kept
}

pub fn write_archive(song: &SongArchive) -> Result<(Vec<u8>, ConversionReport), String> {
    let source_hash = digest(&song.source_bytes);
    let mut voices = Vec::new();
    let mut note_events = 0usize;
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for voice in &song.voices {
        if voice.notes.is_empty() {
            continue;
        }
        note_events += voice.notes.len();
        let body = emit_voice(voice)?;
        files.push((format!("voices/{}.sw", voice.name), body.into_bytes()));
        voices.push(voice.name.clone());
    }

    let mut header = String::new();
    header.push_str(&format!(
        "// {} — {}\n",
        if song.game.is_empty() { &song.format } else { &song.game },
        if song.song.is_empty() { "untitled" } else { &song.song }
    ));
    header.push_str(&format!(
        "// Source {} sha256 {}\n",
        song.source_name, source_hash
    ));
    header.push_str("// The chip track is muted so the note score can be edited. Unmute it to compare.\n");
    for warning in &song.warnings {
        header.push_str(&format!("// Warning: {warning}\n"));
    }
    if let Some(index) = &song.index_bytes {
        header.push_str(&format!(
            "library(\"{}\", \"./library/index.json\", \"{}\");\n",
            song.library_alias,
            digest(index)
        ));
    }
    header.push_str("song.beatsPerMinute = 120;\n");
    for (constant, preset) in &song.presets {
        header.push_str(&format!(
            "const {constant} = loadPreset(\"{}/{preset}\");\n",
            song.library_alias
        ));
    }
    header.push_str(&format!(
        "const chipRef = Muted(Chip({{file: \"source/{}\", \"track\": {}}}));\n",
        song.source_name, song.track
    ));
    for voice in &voices {
        header.push_str(&format!("include(\"./voices/{voice}.sw\");\n"));
    }
    header.push('\n');
    for voice in &voices {
        header.push_str(&format!("{voice}();\n"));
    }
    header.push_str("chip();\n\n");
    header.push_str("track chip() {\n");
    header.push_str("  track.instrument = chipRef;\n");
    header.push_str(&format!("  C4@{:.6}\n", (song.seconds * 2.0).max(0.05)));
    header.push_str("}\n");

    let expanded = header.len() + files.iter().map(|(_, body)| body.len()).sum::<usize>();
    if expanded > SOURCE_LIMIT {
        return Err(format!(
            "Generated Songwalker source exceeds 256 KiB ({expanded} bytes). Shorten the conversion with --seconds."
        ));
    }

    let report = ConversionReport {
        converter: CONVERTER_VERSION.into(),
        format: song.format.clone(),
        game: song.game.clone(),
        song: song.song.clone(),
        source_file: song.source_name.clone(),
        source_sha256: source_hash,
        song_index: song.song_index,
        track: song.track,
        seconds: song.seconds,
        loop_seconds: song.loop_seconds,
        note_events,
        voices,
        warnings: song.warnings.clone(),
        samples: song.samples.clone(),
    };
    let report_bytes = serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?;

    let mut builder = Builder::new("song.sw".into());
    builder
        .append("song.sw".into(), header.as_bytes(), None, None)
        .map_err(|error| error.to_string())?;
    for (path, body) in &files {
        builder
            .append(path.clone(), body, None, None)
            .map_err(|error| error.to_string())?;
    }
    if let Some(index) = &song.index_bytes {
        builder
            .append(
                "library/index.json".into(),
                index,
                Some("./library/index.json".into()),
                None,
            )
            .map_err(|error| error.to_string())?;
    }
    for asset in &song.assets {
        builder
            .append(
                asset.path.clone(),
                &asset.bytes,
                Some(asset.reference.clone()),
                None,
            )
            .map_err(|error| error.to_string())?;
    }
    builder
        .append(
            format!("source/{}", song.source_name),
            &song.source_bytes,
            Some(format!("source/{}", song.source_name)),
            None,
        )
        .map_err(|error| error.to_string())?;
    builder
        .append("conversion.json".into(), &report_bytes, None, None)
        .map_err(|error| error.to_string())?;
    let archive = builder.finish().map_err(|error| {
        if error.contains("256 KiB") || error.contains("size limit") {
            format!("Songwalker archive limit exceeded: {error}")
        } else {
            error
        }
    })?;
    if archive.len() >= ARCHIVE_LIMIT {
        return Err(format!(
            "Songwalker archive exceeds 5 MB ({} bytes)",
            archive.len()
        ));
    }
    Ok((archive, report))
}

fn emit_voice(voice: &VoiceScore) -> Result<String, String> {
    let mut source = String::new();
    source.push_str(&format!("// {}\n", voice.comment));
    source.push_str(&format!("track {}() {{\n", voice.name));
    let bend = thin_curve(voice.pitch_bend.clone(), 4096);
    let expression = thin_curve(voice.expression.clone(), 4096);
    if !bend.is_empty() || !expression.is_empty() {
        source.push_str("  track.automation = {");
        let mut parts = Vec::new();
        if !bend.is_empty() {
            parts.push(format!("pitchBend: {}", curve_literal(&bend, -96.0, 96.0)));
        }
        if !expression.is_empty() {
            parts.push(format!(
                "expression: {}",
                curve_literal(&expression, 0.0, 1.0)
            ));
        }
        source.push_str(&parts.join(", "));
        source.push_str("};\n");
    }
    let mut cursor = 0.0;
    let mut instrument = String::new();
    for note in &voice.notes {
        if note.start > cursor + 0.000001 {
            source.push_str(&format!("  {:.6}\n", note.start - cursor));
            cursor = note.start;
        }
        if instrument != note.instrument {
            source.push_str(&format!("  track.instrument = {};\n", note.instrument));
            instrument = note.instrument.clone();
        }
        let gate = note.gate.max(0.0001);
        source.push_str(&format!(
            "  {}*{}@{:.6}\n  {:.6}\n",
            note.name,
            note.velocity.clamp(1, 127),
            gate,
            gate
        ));
        cursor += gate;
    }
    source.push_str("}\n");
    Ok(source)
}

fn curve_literal(points: &[CurvePoint], min: f64, max: f64) -> String {
    let body = points
        .iter()
        .map(|point| {
            format!(
                "[{:.6}, {:.4}]",
                point.beat,
                point.value.clamp(min, max)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{body}]")
}
