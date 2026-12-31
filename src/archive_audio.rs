//! Prepare pinned, embedded WAV presets for the native Songwalker host.

use serde::Deserialize;
use songwalker_core::{
    archive::{Archive, FileEntry},
    compiler::InstrumentConfig,
    dsp::{
        composite::{CompositeChild, CompositeInstrument},
        engine::AudioEngine,
        sampler::{LoadedZone, SampleBuffer, Sampler},
    },
    package::SongPackage,
    preset::{ADSRConfig, VelocityRange},
};
use std::{collections::HashMap, io::Cursor};
use url::Url;

const MAX_PCM_FRAMES: usize = 2_000_000;

#[derive(Deserialize)]
struct Index {
    entries: Vec<IndexEntry>,
    integrity: HashMap<String, String>,
}

#[derive(Deserialize)]
struct IndexEntry {
    name: String,
    path: String,
}

#[derive(Deserialize)]
struct Preset {
    #[serde(alias = "graph")]
    node: Node,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Node {
    Sampler {
        config: SampleConfig,
    },
    Oscillator {
        config: Oscillator,
    },
    Composite {
        mode: String,
        children: Vec<Node>,
        #[serde(rename = "mixLevels")]
        mix_levels: Option<Vec<f64>>,
        #[serde(rename = "splitPoints")]
        split_points: Option<Vec<u8>>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SampleConfig {
    zones: Vec<Zone>,
    #[serde(default, alias = "isDrumKit")]
    one_shot: bool,
    #[serde(alias = "defaultEnvelope")]
    envelope: Option<ADSRConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Zone {
    key_range: Option<KeyRange>,
    velocity_range: Option<VelocityRange>,
    pitch: Pitch,
    sample_rate: u32,
    #[serde(rename = "loop", alias = "loopPoints")]
    sustain_loop: Option<Loop>,
    audio: WaveRef,
}

#[derive(Deserialize)]
struct KeyRange {
    low: u8,
    high: u8,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pitch {
    root_note: u8,
    #[serde(default)]
    fine_tune_cents: f64,
    #[serde(default)]
    fixed_pitch: bool,
}
#[derive(Deserialize)]
struct Loop {
    start: u64,
    end: u64,
}
#[derive(Deserialize)]
struct WaveRef {
    #[serde(rename = "type")]
    kind: String,
    #[serde(alias = "url")]
    path: String,
    codec: String,
    sha256: Option<String>,
}

#[derive(Deserialize)]
struct Oscillator {
    waveform: String,
    mixer: Option<f64>,
    detune: Option<f64>,
    envelope: Option<ADSRConfig>,
}

struct Assets<'a> {
    archive: &'a Archive,
    base: Url,
    files: HashMap<Url, &'a FileEntry>,
    frames: usize,
}

pub fn prepare(archive: &Archive, score: &SongPackage, rate: u32) -> Result<AudioEngine, String> {
    let base = Url::parse("https://songwalker-archive.invalid/").expect("canonical archive origin");
    let mut files = HashMap::new();
    for file in &archive.manifest().files {
        if let Some(reference) = &file.reference {
            let url = base.join(reference).map_err(|error| error.to_string())?;
            if files.insert(url, file).is_some() {
                return Err("The archive has ambiguous sample references".into());
            }
        }
    }
    let mut assets = Assets {
        archive,
        base,
        files,
        frames: 0,
    };
    let mut engine = AudioEngine::new(f64::from(rate));
    for name in score.required_presets() {
        let (alias, preset_name) = name
            .split_once('/')
            .ok_or("Archive presets need a pinned library alias")?;
        let library = score
            .libraries()
            .iter()
            .find(|library| library.alias == alias)
            .ok_or_else(|| format!("Archive preset '{name}' needs a pinned library"))?;
        let index_url = assets
            .base
            .join(&library.index)
            .map_err(|error| error.to_string())?;
        let index: Index = serde_json::from_slice(&assets.read(&index_url, &library.sha256)?)
            .map_err(|error| error.to_string())?;
        let entry = index
            .entries
            .iter()
            .find(|entry| entry.name == preset_name)
            .ok_or_else(|| format!("Archive preset '{name}' is missing from the index"))?;
        let preset_url = index_url
            .join(&entry.path)
            .map_err(|error| error.to_string())?;
        let preset: Preset =
            serde_json::from_slice(&assets.read_pinned(&index, &index_url, &preset_url, None)?)
                .map_err(|error| error.to_string())?;
        let node = assets.node(preset.node, &index, &index_url, &preset_url, 0)?;
        engine.register_composite(
            name.clone(),
            CompositeInstrument::new_layer(vec![node], None),
        );
    }
    prepare_archive_chips(archive, score, &mut engine, rate)?;
    Ok(engine)
}

fn prepare_archive_chips(archive: &Archive, score: &SongPackage, engine: &mut AudioEngine, _rate: u32) -> Result<(), String> {
    for event in &score.score().events {
        let songwalker_core::compiler::EventKind::Note { instrument, .. } = &event.kind else { continue };
        let Some(settings) = &instrument.chip else { continue };
        if songwalker_core::chip::file_bytes(&settings.file).is_some() {
            continue;
        }
        let bytes = if let Ok(bytes) = archive.file(&settings.file) {
            bytes
        } else if let Some(file) = archive.manifest().files.iter().find(|file| file.reference.as_deref() == Some(settings.file.as_str()) || file.path == settings.file) {
            archive.file(&file.path).or_else(|_| {
                match &file.storage {
                    songwalker_core::archive::Storage::External { url } => fetch_https(url, file.size, &file.sha256),
                    _ => Err("Chip file is missing from the archive".into()),
                }
            })?
        } else if settings.file.starts_with("https://") {
            let file = archive.manifest().files.iter().find(|entry| matches!(&entry.storage, songwalker_core::archive::Storage::External { url } if url == &settings.file))
                .ok_or_else(|| format!("Chip link '{}' is not pinned in the archive", settings.file))?;
            fetch_https(&settings.file, file.size, &file.sha256)?
        } else {
            return Err(format!("Chip file '{}' is not in the archive", settings.file));
        };
        songwalker_core::chip::provide_file(&settings.file, bytes);
    }
    engine.prepare_chips(score.score())
}

fn fetch_https(url: &str, size: usize, digest: &str) -> Result<Vec<u8>, String> {
    let response = reqwest_bytes(url)?;
    if response.len() != size {
        return Err("Linked chip file has the wrong size".into());
    }
    use sha2::{Digest, Sha256};
    if format!("{:x}", Sha256::digest(&response)) != digest.to_ascii_lowercase() {
        return Err("Linked chip file failed its SHA-256 check".into());
    }
    Ok(response)
}

fn reqwest_bytes(url: &str) -> Result<Vec<u8>, String> {
    let output = std::process::Command::new("curl")
        .args(["-fsSL", "--max-filesize", "5000000", url])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!("Could not download chip file {url}"));
    }
    Ok(output.stdout)
}

impl Assets<'_> {
    fn read(&self, url: &Url, digest: &str) -> Result<Vec<u8>, String> {
        let file = self
            .files
            .get(url)
            .filter(|file| file.sha256.eq_ignore_ascii_case(digest))
            .ok_or_else(|| format!("No pinned archive asset for {url}"))?;
        self.archive.file(&file.path)
    }

    fn read_pinned(
        &self,
        index: &Index,
        index_url: &Url,
        url: &Url,
        digest: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        let directory = index_url.join(".").map_err(|error| error.to_string())?;
        let path = url
            .as_str()
            .strip_prefix(directory.as_str())
            .ok_or("Sample URL is outside its pinned library")?;
        let expected = index
            .integrity
            .get(path)
            .ok_or("Sample is absent from the integrity map")?;
        if digest.is_some_and(|value| !expected.eq_ignore_ascii_case(value)) {
            return Err("Sample descriptor and library digest differ".into());
        }
        self.read(url, expected)
    }

    fn node(
        &mut self,
        node: Node,
        index: &Index,
        index_url: &Url,
        preset_url: &Url,
        depth: usize,
    ) -> Result<CompositeChild, String> {
        if depth > 8 {
            return Err("Archive preset has too many nested layers".into());
        }
        match node {
            Node::Sampler { config } => {
                if config.zones.is_empty() || config.zones.len() > 128 {
                    return Err("Invalid archive preset zone count".into());
                }
                let velocity_ranges = config.zones.iter().map(|zone| zone.velocity_range).collect();
                let zones = config
                    .zones
                    .into_iter()
                    .map(|zone| self.zone(zone, config.one_shot, index, index_url, preset_url))
                    .collect::<Result<Vec<_>, _>>()?;
                let mut sampler = Sampler::new(zones, config.one_shot);
                sampler.set_velocity_ranges(velocity_ranges)?;
                sampler.envelope = config.envelope.map(envelope).transpose()?;
                Ok(CompositeChild::Sampler(sampler))
            }
            Node::Oscillator { config } => {
                if !matches!(
                    config.waveform.as_str(),
                    "sine" | "triangle" | "square" | "saw" | "sawtooth"
                ) || config
                    .mixer
                    .is_some_and(|value| !(0.0..=2.0).contains(&value))
                    || config
                        .detune
                        .is_some_and(|value| !(-1200.0..=1200.0).contains(&value))
                {
                    return Err("Invalid archive oscillator".into());
                }
                let env = config.envelope.map(envelope).transpose()?;
                Ok(CompositeChild::Oscillator(InstrumentConfig {
                    waveform: config.waveform,
                    mixer: config.mixer,
                    detune: config.detune,
                    attack: env.as_ref().map(|e| e.attack),
                    decay: env.as_ref().map(|e| e.decay),
                    sustain: env.as_ref().map(|e| e.sustain),
                    release: env.as_ref().map(|e| e.release),
                    ..InstrumentConfig::default()
                }))
            }
            Node::Composite {
                mode,
                children,
                mix_levels,
                split_points,
            } => {
                if children.is_empty()
                    || children.len() > 16
                    || mix_levels.as_ref().is_some_and(|levels| {
                        levels.iter().any(|level| !(0.0..=1.0).contains(level))
                    })
                    || split_points
                        .as_ref()
                        .is_some_and(|points| points.iter().any(|point| *point > 127))
                {
                    return Err("Invalid archive preset layers".into());
                }
                let children = children
                    .into_iter()
                    .map(|child| self.node(child, index, index_url, preset_url, depth + 1))
                    .collect::<Result<Vec<_>, _>>()?;
                let composite = match mode.as_str() {
                    "layer" => CompositeInstrument::new_layer(children, mix_levels),
                    "split" => CompositeInstrument::new_split(children, split_points),
                    "chain" => CompositeInstrument::new_layer(children, None),
                    _ => return Err("Unknown archive preset layer mode".into()),
                };
                Ok(CompositeChild::Composite(Box::new(composite)))
            }
        }
    }

    fn zone(
        &mut self,
        zone: Zone,
        one_shot: bool,
        index: &Index,
        index_url: &Url,
        preset_url: &Url,
    ) -> Result<LoadedZone, String> {
        let (low, high) = zone
            .key_range
            .map_or((0, 127), |range| (range.low, range.high));
        if high > 127
            || low > high
            || zone.pitch.root_note > 127
            || !(-1200.0..=1200.0).contains(&zone.pitch.fine_tune_cents)
            || zone.audio.kind != "external"
            || zone.audio.codec != "wav"
        {
            return Err("Native archive playback requires valid embedded WAV zones".into());
        }
        let url = preset_url
            .join(&zone.audio.path)
            .map_err(|error| error.to_string())?;
        let bytes = self.read_pinned(index, index_url, &url, zone.audio.sha256.as_deref())?;
        let mut reader =
            hound::WavReader::new(Cursor::new(bytes)).map_err(|error| error.to_string())?;
        let spec = reader.spec();
        let frames = reader.duration() as usize;
        let channels = usize::from(spec.channels);
        if !(1..=2).contains(&spec.channels)
            || !(8000..=96000).contains(&spec.sample_rate)
            || reader.len() as usize != frames * channels
            || zone.sample_rate != spec.sample_rate
            || frames > MAX_PCM_FRAMES - self.frames
        {
            return Err("Invalid sample rate, channel count, or decoded sample budget".into());
        }
        self.frames += frames;
        let (loop_start, loop_end) = match zone.sustain_loop {
            Some(region) if !one_shot => {
                if region.end <= region.start || region.end > frames as u64 {
                    return Err("Archive sample sustain loop is outside the WAV".into());
                }
                (Some(region.start), Some(region.end))
            }
            _ => (None, None),
        };
        let mut pcm = vec![0.0; frames];
        let scale = f64::from(spec.channels);
        match spec.sample_format {
            hound::SampleFormat::Float => {
                for (index, value) in reader.samples::<f32>().enumerate() {
                    let value = value.map_err(|error| error.to_string())?;
                    if !value.is_finite() {
                        return Err("Invalid archive sample value".into());
                    }
                    pcm[index / channels] += f64::from(value) / scale;
                }
            }
            hound::SampleFormat::Int => {
                let scale = scale * 2.0_f64.powi(i32::from(spec.bits_per_sample) - 1);
                for (index, value) in reader.samples::<i32>().enumerate() {
                    pcm[index / channels] +=
                        f64::from(value.map_err(|error| error.to_string())?) / scale;
                }
            }
        }
        Ok(LoadedZone {
            key_range_low: low,
            key_range_high: high,
            root_note: zone.pitch.root_note,
            fine_tune_cents: zone.pitch.fine_tune_cents,
            fixed_pitch: zone.pitch.fixed_pitch,
            sample_rate: spec.sample_rate,
            loop_start,
            loop_end,
            buffer: SampleBuffer::new(pcm, spec.sample_rate),
        })
    }
}

fn envelope(value: ADSRConfig) -> Result<ADSRConfig, String> {
    if [value.attack, value.decay, value.release]
        .into_iter()
        .all(|part| (0.0..=120.0).contains(&part))
        && (0.0..=1.0).contains(&value.sustain)
    {
        Ok(value)
    } else {
        Err("Invalid archive instrument envelope".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use songwalker_core::archive::Builder;

    fn digest(data: &[u8]) -> String {
        format!("{:x}", Sha256::digest(data))
    }

    #[test]
    fn native_archive_prepares_pinned_wav_and_resumes_mid_note() {
        let mut bytes = Cursor::new(Vec::new());
        {
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 8_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::new(&mut bytes, spec).unwrap();
            for frame in 0..8_000 {
                let value = (f64::sin(frame as f64 * std::f64::consts::TAU / 20.0) * 6000.0) as i16;
                writer.write_sample(value).unwrap();
            }
            writer.finalize().unwrap();
        }
        let wav = bytes.into_inner();
        let preset = serde_json::to_vec(&serde_json::json!({
            "node": {
                "type": "sampler",
                "config": { "zones": [{
                    "sampleRate": 8000,
                    "velocityRange": { "low": 64, "high": 127 },
                    "pitch": { "rootNote": 69 },
                    "loop": { "start": 200, "end": 7000 },
                    "audio": { "type": "external", "path": "sample.wav", "codec": "wav", "sha256": digest(&wav) }
                }]}
            }
        })).unwrap();
        let index = serde_json::to_vec(&serde_json::json!({
            "entries": [{ "name": "Pad", "path": "preset.json" }],
            "integrity": { "preset.json": digest(&preset), "sample.wav": digest(&wav) }
        }))
        .unwrap();
        let source = format!(
            r#"
library("Demo", "./index.json", "{}");
song.beatsPerMinute = 120;
tone(loadPreset("Demo/Pad"));
track tone(inst) {{ track.instrument = inst; A4*63@1 1 A4*64@4 4 }}
"#,
            digest(&index)
        );
        let mut builder = Builder::new("song.sw".into());
        builder
            .append("song.sw".into(), source.as_bytes(), None, None)
            .unwrap();
        for (path, data) in [
            ("index.json", index),
            ("preset.json", preset),
            ("sample.wav", wav),
        ] {
            builder
                .append(path.into(), &data, Some(format!("./{path}")), None)
                .unwrap();
        }
        let archive = Archive::open(builder.finish().unwrap()).unwrap();
        let score = SongPackage::compile(&archive.playback_source(None).unwrap()).unwrap();
        let engine = prepare(&archive, &score, 8_000).unwrap();
        let mut continuous = engine.render_cursor(score.score());
        let mut resumed = engine.render_cursor(score.score());
        let mut expected = [0.0; 7000];
        let mut actual = [0.0; 1000];
        assert_eq!(continuous.render_into(&mut expected), expected.len());
        assert!(expected[..4000].iter().all(|&sample| sample == 0.0));
        resumed.seek(6000);
        assert_eq!(resumed.render_into(&mut actual), actual.len());
        assert!(actual.iter().any(|sample| sample.abs() > 0.01));
        assert_eq!(expected[6000..], actual);
    }
}
