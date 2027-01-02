//! Turn an SPC snapshot into a SongWalker archive.

use super::brr::wav_bytes;
use super::cpu::SpcCpu;
use super::dsp::log_voices;
use super::dump::{SAMPLE_RATE, extract_samples, parse_spc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use songwalker_core::dsp::tuner::{analyze_sample, detect_pitch};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Serialize)]
pub struct SampleReport {
    pub srcn: u8,
    pub frames: usize,
    pub loops: bool,
    pub root_note: u8,
    pub fine_tune_cents: f64,
    pub tuned: bool,
    pub confidence: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConvertReport {
    pub game: String,
    pub song: String,
    pub seconds: f64,
    pub samples: Vec<SampleReport>,
    pub note_events: usize,
    pub transcribed: bool,
    pub halted: bool,
    pub halt_pc: u16,
    pub halt_opcode: u8,
    pub archive_bytes: usize,
    pub siblings: Vec<String>,
}

pub struct Converted {
    pub archive: Vec<u8>,
    pub report: ConvertReport,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn note_name(midi: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let octave = midi as i16 / 12 - 1;
    format!("{}{octave}", NAMES[(midi % 12) as usize])
}

fn midi_for_pitch(root: u8, cents: f64, pitch: u16) -> u8 {
    let ratio = (pitch.max(1) as f64) / 4096.0;
    let midi = root as f64 + cents / 100.0 + 12.0 * ratio.log2();
    midi.round().clamp(0.0, 127.0) as u8
}

fn median_pitch(events: &[super::dsp::VoiceEvent], srcn: u8) -> Option<u16> {
    let mut pitches: Vec<u16> = events
        .iter()
        .filter(|event| event.on && event.srcn == srcn)
        .map(|event| event.pitch)
        .collect();
    if pitches.is_empty() {
        return None;
    }
    pitches.sort_unstable();
    Some(pitches[pitches.len() / 2])
}

fn fallback_root(pitch: Option<u16>) -> u8 {
    let Some(pitch) = pitch else {
        return 60;
    };
    midi_for_pitch(60, 0.0, pitch)
}

pub fn convert_path(path: &Path, seconds: Option<f64>) -> Result<Converted, String> {
    convert_spc_song(path, 0, seconds).map(|song| {
        let archive_bytes = song.archive.len();
        Converted {
            archive: song.archive,
            report: ConvertReport {
                game: song.report.game,
                song: song.report.song,
                seconds: song.report.seconds,
                samples: Vec::new(),
                note_events: song.report.note_events,
                transcribed: song.report.note_events > 0,
                halted: false,
                halt_pc: 0,
                halt_opcode: 0,
                archive_bytes,
                siblings: Vec::new(),
            },
        }
    })
}

pub fn list_spc_songs(path: &Path) -> Result<Vec<String>, String> {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".sp2") || fs::read(path).ok().is_some_and(|bytes| bytes.starts_with(b"KSPC")) {
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        return crate::chip_score::spc2::list_songs(&bytes);
    }
    if name.ends_with(".spc") {
        return Ok(vec![path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("song.spc")
            .to_string()]);
    }
    let (_, names) = load_spc_set(path)?;
    Ok(names)
}

pub fn convert_spc_song(
    path: &Path,
    index: usize,
    seconds: Option<f64>,
) -> Result<crate::chip_score::ConvertedSong, String> {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("song.spc")
        .to_ascii_lowercase();
    if name.ends_with(".sp2") {
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        let song = crate::chip_score::spc2::song(&bytes, index)?;
        return convert_spc_bytes(&song.bytes, "song.spc", 0, seconds, crate::chip_score::spc2::list_songs(&bytes)?);
    }
    let (spc, siblings) = load_spc(path, index)?;
    convert_spc_bytes(&spc, "song.spc", index, seconds, siblings)
}

pub fn convert_spc_bytes(
    bytes: &[u8],
    _name: &str,
    index: usize,
    seconds: Option<f64>,
    siblings: Vec<String>,
) -> Result<crate::chip_score::ConvertedSong, String> {
    if bytes.starts_with(b"KSPC") {
        let song = crate::chip_score::spc2::song(bytes, index)?;
        return convert_spc_bytes(&song.bytes, "song.spc", index, seconds, siblings);
    }
    let converted = convert_spc(bytes, seconds, siblings)?;
    Ok(crate::chip_score::ConvertedSong {
        file_stem: crate::chip_score::safe_stem(if converted.report.song.is_empty() {
            "song"
        } else {
            &converted.report.song
        }),
        archive: converted.archive,
        report: crate::chip_score::write::ConversionReport {
            converter: crate::chip_score::write::CONVERTER_VERSION.into(),
            format: "SPC".into(),
            game: converted.report.game,
            song: converted.report.song,
            source_file: "song.spc".into(),
            source_sha256: digest(bytes),
            song_index: index as u32,
            track: 1,
            seconds: converted.report.seconds,
            loop_seconds: None,
            note_events: converted.report.note_events,
            voices: Vec::new(),
            warnings: Vec::new(),
            samples: serde_json::to_value(&converted.report.samples).unwrap_or(serde_json::Value::Null),
        },
    })
}

pub fn convert_spc(bytes: &[u8], seconds: Option<f64>, siblings: Vec<String>) -> Result<Converted, String> {
    let dump = parse_spc(bytes)?;
    let extracted = extract_samples(&dump);
    if extracted.is_empty() {
        return Err("SPC snapshot has no usable BRR samples".into());
    }
    let play_seconds = play_length(bytes, seconds, dump.seconds)?;

    let mut cpu = SpcCpu::from_dump(&dump);
    let log = log_voices(&mut cpu, play_seconds);
    if cpu.halted && (log.samples as f64) < play_seconds * 32_000.0 - 32.0 {
        return Err(format!(
            "SPC CPU halted at ${:04X} on opcode ${:02X} before the song ended",
            cpu.halt_pc, cpu.halt_opcode
        ));
    }
    let used: std::collections::BTreeSet<u8> = log.events.iter().map(|event| event.srcn).collect();
    let transcribed = log.events.iter().any(|event| event.on);

    let mut reports = Vec::new();
    let mut wavs = Vec::new();
    let mut presets = Vec::new();
    for sample in &extracted {
        let wav = wav_bytes(&sample.decoded.pcm, SAMPLE_RATE)?;
        let pcm_f32: Vec<f32> = sample
            .decoded
            .pcm
            .iter()
            .map(|value| f32::from(*value) / 32768.0)
            .collect();
        let tuned_pcm = sample
            .decoded
            .loop_start
            .filter(|start| sample.decoded.pcm.len().saturating_sub(*start) >= 2_000)
            .map(|start| &pcm_f32[start..])
            .unwrap_or(&pcm_f32);
        let window: Vec<f64> = tuned_pcm.iter().map(|sample| f64::from(*sample)).collect();
        let detected = detect_pitch(&window, SAMPLE_RATE, Some(32.0), Some(6_000.0));
        let estimate = analyze_sample(tuned_pcm, SAMPLE_RATE)
            .or_else(|| analyze_sample(&pcm_f32, SAMPLE_RATE))
            .or_else(|| {
                (detected.confidence >= 0.75 && !detected.is_noise && detected.frequency > 0.0)
                    .then_some(detected.clone())
            });
        let observed = median_pitch(&log.events, sample.srcn);
        let (root, cents, tuned, confidence, fixed) = match estimate {
            Some(estimate) if !estimate.is_noise && estimate.confidence >= 0.7 => (
                estimate.midi_note,
                estimate.fine_tune_cents,
                true,
                estimate.confidence,
                false,
            ),
            Some(estimate) => (
                fallback_root(observed),
                0.0,
                false,
                estimate.confidence,
                estimate.is_noise || !sample.loops,
            ),
            None => (
                fallback_root(observed),
                0.0,
                false,
                detected.confidence,
                detected.is_noise || !sample.loops,
            ),
        };
        let wav_name = format!("sample-{:02}.wav", sample.srcn);
        let preset_name = format!("sample-{:02}.json", sample.srcn);
        let wav_hash = digest(&wav);
        let mut zone = serde_json::json!({
            "keyRange": { "low": 0, "high": 127 },
            "pitch": { "rootNote": root, "fineTuneCents": cents, "fixedPitch": fixed },
            "sampleRate": SAMPLE_RATE,
            "audio": { "type": "external", "path": wav_name, "codec": "wav", "sha256": wav_hash }
        });
        if sample.loops {
            let start = sample.decoded.loop_start.unwrap_or(0) as u64;
            let end = sample.decoded.pcm.len() as u64;
            if end > start {
                zone["loop"] = serde_json::json!({ "start": start, "end": end });
            }
        }
        let preset = serde_json::json!({
            "format": "songwalker-preset",
            "version": 1,
            "name": format!("Sample {:02}", sample.srcn),
            "category": "sampler",
            "tags": ["spc", "snes"],
            "node": {
                "type": "sampler",
                "config": {
                    "oneShot": !sample.loops,
                    "zones": [zone]
                }
            }
        });
        let preset_bytes = serde_json::to_vec_pretty(&preset).map_err(|error| error.to_string())?;
        reports.push(SampleReport {
            srcn: sample.srcn,
            frames: sample.decoded.pcm.len(),
            loops: sample.loops,
            root_note: root,
            fine_tune_cents: cents,
            tuned,
            confidence,
        });
        wavs.push((wav_name, wav, wav_hash));
        presets.push((preset_name, preset_bytes, sample.srcn, root, cents, fixed));
    }

    let mut index_entries = Vec::new();
    let mut integrity = serde_json::Map::new();
    for (name, bytes, srcn, _, _, _) in &presets {
        if transcribed && !used.contains(srcn) {
            continue;
        }
        index_entries.push(serde_json::json!({
            "type": "preset",
            "name": format!("Sample {srcn:02}"),
            "path": name,
            "category": "sampler",
            "tags": ["spc", "snes"]
        }));
        integrity.insert(name.clone(), serde_json::Value::String(digest(bytes)));
    }
    for (name, _, hash) in &wavs {
        let srcn: u8 = name
            .trim_start_matches("sample-")
            .trim_end_matches(".wav")
            .parse()
            .unwrap_or(0);
        if transcribed && !used.contains(&srcn) {
            continue;
        }
        integrity.insert(name.clone(), serde_json::Value::String(hash.clone()));
    }
    let index = serde_json::json!({
        "format": "songwalker-index",
        "version": 1,
        "name": "Spc",
        "entries": index_entries,
        "integrity": integrity
    });
    let index_bytes = serde_json::to_vec_pretty(&index).map_err(|error| error.to_string())?;
    let index_hash = digest(&index_bytes);

    let (archive, written) = emit_archive(
        bytes,
        &dump,
        &index_bytes,
        &presets,
        &wavs,
        &used,
        transcribed,
        &log,
        &reports,
        play_seconds,
    )?;
    let note_events = written.note_events;
    let _ = index_hash;
    Ok(Converted {
        report: ConvertReport {
            game: dump.game,
            song: dump.song,
            seconds: log.samples as f64 / 32_000.0,
            samples: reports,
            note_events,
            transcribed,
            halted: cpu.halted,
            halt_pc: cpu.halt_pc,
            halt_opcode: cpu.halt_opcode,
            archive_bytes: archive.len(),
            siblings,
        },
        archive,
    })
}

fn emit_preview(
    dump: &super::dump::SpcDump,
    index_hash: &str,
    presets: &[(String, Vec<u8>, u8, u8, f64, bool)],
) -> Result<String, String> {
    let mut source = String::new();
    source.push_str(&format!(
        "// {} — {}\n",
        if dump.game.is_empty() { "SPC" } else { &dump.game },
        if dump.song.is_empty() { "untitled" } else { &dump.song }
    ));
    source.push_str("// Voice transcription produced no key-on events; this preview plays each extracted sample.\n");
    source.push_str(&format!(
        "library(\"Spc\", \"./library/index.json\", \"{index_hash}\");\n"
    ));
    source.push_str("song.beatsPerMinute = 120;\n");
    for (_, _, srcn, _, _, _) in presets {
        source.push_str(&format!(
            "const s{srcn:02} = loadPreset(\"Spc/Sample {srcn:02}\");\n"
        ));
    }
    source.push_str("preview();\n\ntrack preview() {\n");
    for (_, _, srcn, root, _, _) in presets {
        source.push_str(&format!("  track.instrument = s{srcn:02};\n"));
        source.push_str(&format!("  {}@1 1\n", note_name(*root)));
    }
    source.push_str("}\n");
    Ok(source)
}

fn emit_song(
    dump: &super::dump::SpcDump,
    index_hash: &str,
    presets: &[(String, Vec<u8>, u8, u8, f64, bool)],
    events: &[super::dsp::VoiceEvent],
    reports: &[SampleReport],
) -> Result<String, String> {
    let mut source = String::new();
    source.push_str(&format!(
        "// {} — {}\n",
        if dump.game.is_empty() { "SPC" } else { &dump.game },
        if dump.song.is_empty() { "untitled" } else { &dump.song }
    ));
    source.push_str(&format!(
        "library(\"Spc\", \"./library/index.json\", \"{index_hash}\");\n"
    ));
    source.push_str("song.beatsPerMinute = 120;\n");
    let mut declared = std::collections::BTreeSet::new();
    for event in events {
        declared.insert(event.srcn);
    }
    for srcn in &declared {
        source.push_str(&format!(
            "const s{srcn:02} = loadPreset(\"Spc/Sample {srcn:02}\");\n"
        ));
    }
    for voice in 0..8u8 {
        if events.iter().any(|event| event.voice == voice && event.on) {
            source.push_str(&format!("voice{voice}();\n"));
        }
    }
    for voice in 0..8u8 {
        let ons: Vec<_> = events
            .iter()
            .filter(|event| event.voice == voice)
            .cloned()
            .collect();
        if !ons.iter().any(|event| event.on) {
            continue;
        }
        source.push_str(&format!("\ntrack voice{voice}() {{\n"));
        let mut cursor = 0.0f64;
        let mut open: Option<&super::dsp::VoiceEvent> = None;
        let mut current_srcn = None;
        for event in &ons {
            let beat = event.sample as f64 / 32_000.0 * 2.0;
            if event.on {
                open = Some(event);
            } else if let Some(start) = open.take() {
                let start_beat = start.sample as f64 / 32_000.0 * 2.0;
                let gate = (beat - start_beat).max(0.05);
                if start_beat > cursor + 0.001 {
                    source.push_str(&format!("  {:.3}\n", start_beat - cursor));
                    cursor = start_beat;
                }
                if current_srcn != Some(start.srcn) {
                    source.push_str(&format!("  track.instrument = s{:02};\n", start.srcn));
                    current_srcn = Some(start.srcn);
                }
                let preset = presets.iter().find(|item| item.2 == start.srcn);
                let (root, cents, fixed) = preset
                    .map(|item| (item.3, item.4, item.5))
                    .or_else(|| {
                        reports
                            .iter()
                            .find(|item| item.srcn == start.srcn)
                            .map(|item| (item.root_note, item.fine_tune_cents, !item.tuned))
                    })
                    .unwrap_or((60, 0.0, true));
                let midi = if fixed {
                    root
                } else {
                    midi_for_pitch(root, cents, start.pitch)
                };
                let velocity = start.volume.clamp(1, 127);
                source.push_str(&format!(
                    "  {}*{velocity}@{gate:.3}\n  {gate:.3}\n",
                    note_name(midi)
                ));
                cursor += gate;
            }
        }
        source.push_str("}\n");
    }
    Ok(source)
}

fn play_length(bytes: &[u8], seconds: Option<f64>, tagged: Option<u32>) -> Result<f64, String> {
    if let Some(seconds) = seconds {
        if !(0.05..=600.0).contains(&seconds) {
            return Err("Conversion length must be between 0.05 and 600 seconds".into());
        }
        return Ok(seconds);
    }
    if let Some(tagged) = tagged {
        return Ok(f64::from(tagged).clamp(0.05, 600.0));
    }
    songwalker_core::chip::song_seconds(bytes, 1)
        .map(|value| value.clamp(0.05, 600.0))
        .or_else(|_| {
            if cfg!(target_arch = "wasm32") {
                Ok(20.0)
            } else {
                Err("Could not read the SPC playback length".into())
            }
        })
}

fn emit_archive(
    source_bytes: &[u8],
    dump: &super::dump::SpcDump,
    index_bytes: &[u8],
    presets: &[(String, Vec<u8>, u8, u8, f64, bool)],
    wavs: &[(String, Vec<u8>, String)],
    used: &std::collections::BTreeSet<u8>,
    transcribed: bool,
    log: &super::dsp::VoiceLog,
    reports: &[SampleReport],
    seconds: f64,
) -> Result<(Vec<u8>, crate::chip_score::write::ConversionReport), String> {
    let mut assets = Vec::new();
    let mut preset_loads = Vec::new();
    for (name, bytes, srcn, _, _, _) in presets {
        if transcribed && !used.contains(srcn) {
            continue;
        }
        assets.push(crate::chip_score::write::Asset {
            path: format!("library/{name}"),
            reference: format!("./library/{name}"),
            bytes: bytes.clone(),
        });
        preset_loads.push((format!("s{srcn:02}"), format!("Sample {srcn:02}")));
    }
    for (name, bytes, _) in wavs {
        let srcn: u8 = name
            .trim_start_matches("sample-")
            .trim_end_matches(".wav")
            .parse()
            .unwrap_or(0);
        if transcribed && !used.contains(&srcn) {
            continue;
        }
        assets.push(crate::chip_score::write::Asset {
            path: format!("library/{name}"),
            reference: format!("./library/{name}"),
            bytes: bytes.clone(),
        });
    }
    let voices = if transcribed {
        spc_voices(presets, log, reports)
    } else {
        Vec::new()
    };
    let mut warnings = vec![
        "Echo, noise, pitch modulation, and the SNES output filter stay on the chip track.".into(),
        "Sample roots are estimated. A wrong root shifts the written pitch; the chip track keeps the original tuning.".into(),
    ];
    if !transcribed {
        warnings.push("No key-on events were logged. The archive keeps the chip track and extracted samples.".into());
    }
    let song = crate::chip_score::write::SongArchive {
        game: dump.game.clone(),
        song: dump.song.clone(),
        format: "SPC".into(),
        source_name: "song.spc".into(),
        source_bytes: source_bytes.to_vec(),
        song_index: 0,
        track: 1,
        seconds,
        loop_seconds: None,
        library_alias: "Spc".into(),
        index_bytes: Some(index_bytes.to_vec()),
        assets,
        presets: preset_loads,
        voices,
        warnings,
        samples: serde_json::to_value(reports).unwrap_or(serde_json::Value::Null),
    };
    crate::chip_score::write::write_archive(&song)
}

fn spc_voices(
    presets: &[(String, Vec<u8>, u8, u8, f64, bool)],
    log: &super::dsp::VoiceLog,
    reports: &[SampleReport],
) -> Vec<crate::chip_score::write::VoiceScore> {
    let mut voices = Vec::new();
    for voice in 0..8u8 {
        let events: Vec<_> = log.events.iter().filter(|event| event.voice == voice).collect();
        if !events.iter().any(|event| event.on) {
            continue;
        }
        let mut score = crate::chip_score::write::VoiceScore {
            name: format!("dsp{}", voice + 1),
            comment: format!("dsp{} uses the SPC sample named in each instrument change", voice + 1),
            notes: Vec::new(),
            pitch_bend: Vec::new(),
            expression: Vec::new(),
        };
        let mut open: Option<&super::dsp::VoiceEvent> = None;
        for event in events {
            if event.on {
                open = Some(event);
                continue;
            }
            let Some(start) = open.take() else { continue };
            let preset = presets.iter().find(|item| item.2 == start.srcn);
            let (root, cents, fixed) = preset
                .map(|item| (item.3, item.4, item.5))
                .or_else(|| {
                    reports.iter().find(|item| item.srcn == start.srcn).map(|item| {
                        (item.root_note, item.fine_tune_cents, !item.tuned)
                    })
                })
                .unwrap_or((60, 0.0, true));
            let midi = if fixed {
                root
            } else {
                midi_for_pitch(root, cents, start.pitch)
            };
            let start_beat = crate::chip_score::write::beat(start.sample, 32_000);
            let end_beat = crate::chip_score::write::beat(event.sample, 32_000);
            score.notes.push(crate::chip_score::write::Note {
                start: start_beat,
                gate: (end_beat - start_beat).max(0.0001),
                name: note_name(midi),
                velocity: 127,
                instrument: format!("s{:02}", start.srcn),
            });
            for point in log.motion.iter().filter(|point| {
                point.voice == voice && point.sample >= start.sample && point.sample <= event.sample
            }) {
                let bend = if start.pitch > 0 && point.pitch > 0 {
                    12.0 * (f64::from(point.pitch) / f64::from(start.pitch)).log2()
                } else {
                    0.0
                };
                let beat = crate::chip_score::write::beat(point.sample, 32_000);
                score.pitch_bend.push(crate::chip_score::write::CurvePoint { beat, value: bend });
                score.expression.push(crate::chip_score::write::CurvePoint {
                    beat,
                    value: f64::from(point.volume) / 127.0,
                });
            }
        }
        if !score.notes.is_empty() {
            let srcn = log
                .events
                .iter()
                .find(|event| event.voice == voice && event.on)
                .map(|event| event.srcn)
                .unwrap_or(0);
            let root = reports
                .iter()
                .find(|item| item.srcn == srcn)
                .map(|item| note_name(item.root_note))
                .unwrap_or_else(|| "C4".into());
            score.comment = format!("dsp{} sample Sample {srcn:02}, root {root}", voice + 1);
            voices.push(score);
        }
    }
    voices
}

fn load_spc_set(path: &Path) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    let (first, names) = load_spc(path, 0)?;
    let _ = first;
    Ok((Vec::new(), names))
}

pub fn load_spc(path: &Path, index: usize) -> Result<(Vec<u8>, Vec<String>), String> {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".spc") {
        return Ok((fs::read(path).map_err(|error| error.to_string())?, Vec::new()));
    }
    if name.ends_with(".rom") || name.ends_with(".sfc") || name.ends_with(".smc") {
        return Err("ROM images are not converted; upload an SPC dump or an RSN pack".into());
    }
    let temp = tempfile_dir()?;
    let siblings = if name.ends_with(".rsn") || name.ends_with(".rar") {
        extract_archive("unrar", &["x", "-o+", "-idq"], path, &temp)?
    } else if name.ends_with(".zip") {
        extract_archive("unzip", &["-o", "-q"], path, &temp)?
    } else {
        return Err("Upload an .spc file, an .rsn pack, or a zip of SPC dumps".into());
    };
    let chosen = siblings
        .get(index)
        .ok_or_else(|| "Archive contains no SPC dumps".to_string())?;
    let bytes = fs::read(chosen).map_err(|error| error.to_string())?;
    let names = siblings
        .iter()
        .filter_map(|path| path.file_name()?.to_str().map(str::to_string))
        .collect();
    let _ = fs::remove_dir_all(&temp);
    Ok((bytes, names))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_the_first_unsquadron_dump_when_the_pack_is_present() {
        let path = Path::new("/home/ari/dev/songwalker/samples/spcsets/a88.rsn");
        if !path.exists() {
            return;
        }
        let converted = convert_path(path, Some(4.0)).expect("a88 pack");
        assert!(!converted.report.siblings.is_empty());
        assert!(!converted.archive.is_empty());
        assert!(converted.report.note_events >= 1);
    }
}

fn tempfile_dir() -> Result<PathBuf, String> {
    let path = std::env::temp_dir().join(format!("songwalker-spc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).map_err(|error| error.to_string())?;
    Ok(path)
}

fn extract_archive(tool: &str, args: &[&str], archive: &Path, dest: &Path) -> Result<Vec<PathBuf>, String> {
    let mut command = Command::new(tool);
    command.args(args).arg(archive);
    if tool == "unzip" {
        command.arg("-d").arg(dest);
    } else {
        command.arg(dest);
    }
    let status = command
        .status()
        .map_err(|error| format!("{tool} failed: {error}"))?;
    if !status.success() {
        return Err(format!("{tool} could not extract {}", archive.display()));
    }
    let mut files = Vec::new();
    collect_spc(dest, &mut files)?;
    files.sort();
    Ok(files)
}

fn collect_spc(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            collect_spc(&path, files)?;
        } else if path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("spc"))
        {
            files.push(path);
        }
    }
    Ok(())
}
