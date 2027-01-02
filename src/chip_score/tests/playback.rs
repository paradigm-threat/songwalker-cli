//! Render converted archives and compare them with the original chip file.

use super::*;
use songwalker_core::chip::{self, ChipSettings};
use songwalker_core::dsp::tuner::detect_pitch;
use songwalker_core::package::SongPackage;

const RATE: u32 = 22_050;

struct Case {
    label: &'static str,
    bytes: Vec<u8>,
    name: &'static str,
    seconds: f64,
    chip_voice: &'static str,
    score_voice: &'static str,
    /// Songwalker chip playback is quieter than the raw chip render by this measured ratio.
    chip_gain: f32,
    note_pitch_cents: f64,
    note_envelope: f32,
    note_holds_until: f64,
}

#[test]
fn spc_playback_matches_the_original_chip_and_note_score() {
    check(&Case {
        label: "spc",
        bytes: fixture_spc(1),
        name: "song.spc",
        seconds: 0.8,
        chip_voice: "DSP 1",
        score_voice: "dsp1",
        chip_gain: 0.568,
        note_pitch_cents: 50.0,
        note_envelope: 0.95,
        note_holds_until: 0.75,
    });
}

#[test]
fn nsf_playback_matches_the_original_chip_and_square_one() {
    check(&Case {
        label: "nsf",
        bytes: held_nsf(),
        name: "song.nsf",
        seconds: 0.25,
        chip_voice: "Square 1",
        score_voice: "square1",
        chip_gain: 0.628,
        note_pitch_cents: 8.0,
        note_envelope: 0.90,
        note_holds_until: 0.22,
    });
}

#[test]
fn vgm_playback_matches_the_original_chip_and_psg_tone() {
    check(&Case {
        label: "vgm",
        bytes: fixture_vgm(),
        name: "song.vgm",
        seconds: 1.0,
        chip_voice: "Square 1",
        score_voice: "psg1",
        chip_gain: 0.626,
        note_pitch_cents: 12.0,
        note_envelope: 0.95,
        note_holds_until: 0.90,
    });
}

#[test]
fn gbs_playback_matches_the_original_chip_and_square_one() {
    check(&Case {
        label: "gbs",
        bytes: fixture_gbs(),
        name: "song.gbs",
        seconds: 0.2,
        chip_voice: "Square 1",
        score_voice: "square_1",
        chip_gain: 0.627,
        note_pitch_cents: 8.0,
        note_envelope: 0.60,
        note_holds_until: 0.15,
    });
}

#[test]
fn a_later_archive_does_not_reuse_the_previous_chip_file() {
    let first = convert_bytes(&fixture_nsf(), "song.nsf", 0, Some(0.25)).expect("first");
    let second = convert_bytes(&held_nsf(), "song.nsf", 0, Some(0.25)).expect("second");
    let first_pcm = chip_reference(&first.archive);
    let second_pcm = chip_reference(&second.archive);
    let first_end = audible_end(&trim(&first_pcm, 0.25)).expect("first tone");
    let second_end = audible_end(&trim(&second_pcm, 0.25)).expect("second tone");
    assert!(first_end < 0.15, "length counter should silence the first fixture, ended at {first_end}");
    assert!(second_end > 0.22, "held fixture should keep sounding, ended at {second_end}");
}

fn held_nsf() -> Vec<u8> {
    let mut nsf = fixture_nsf();
    // $4000 = $BF: length-counter halt and constant volume, so the pulse stays on.
    nsf[0x86] = 0xbf;
    nsf
}

fn check(case: &Case) {
    let converted = convert_bytes(&case.bytes, case.name, 0, Some(case.seconds))
        .unwrap_or_else(|error| panic!("{} conversion failed: {error}", case.label));
    let archive = Archive::open(converted.archive).expect("archive");
    let report: serde_json::Value =
        serde_json::from_slice(&archive.file("conversion.json").expect("report")).unwrap();
    let voices = report["voices"].as_array().cloned().unwrap_or_default();
    assert!(
        voices.iter().any(|voice| voice.as_str() == Some(case.score_voice)),
        "{} missing score voice {}",
        case.label,
        case.score_voice
    );

    let original = trim(&render_original(&case.bytes, case.name, converted.report.track), case.seconds);
    let chip_ref = trim(&chip_reference_archive(&archive), case.seconds);
    let notes = trim(&note_score(&archive, None), case.seconds);
    assert!(rms(&original) > 0.02, "{} original chip render is silent", case.label);
    assert!(rms(&notes) > 0.01, "{} note score is silent", case.label);

    assert_chip_close(case, "mix", &original, &chip_ref);
    assert_note_close(case, "mix", &original, &notes);

    let isolated = chip::render_isolated_voices(&case.bytes, converted.report.track, case.seconds, RATE)
        .unwrap_or_else(|error| panic!("{} isolated voices: {error}", case.label));
    let chip_voice = isolated
        .iter()
        .find(|(name, _)| name == case.chip_voice)
        .unwrap_or_else(|| panic!("{} has no chip voice {}", case.label, case.chip_voice));
    assert!(rms(&chip_voice.1) > 0.02, "{} isolated {} is silent", case.label, case.chip_voice);
    for (name, pcm) in &isolated {
        if name != case.chip_voice {
            assert!(rms(pcm) < 0.005, "{} voice {name} should be silent, rms {}", case.label, rms(pcm));
        }
    }

    let note_voice = trim(&note_score(&archive, Some(case.score_voice)), case.seconds);
    assert_note_close(case, case.score_voice, &chip_voice.1, &note_voice);

    let chip_voices = chip::inspect(&case.bytes).expect("inspect").voices;
    let mute = chip_voices
        .into_iter()
        .filter(|name| name != case.chip_voice)
        .collect::<Vec<_>>();
    let chip_voice_ref = trim(&render_archive(&archive, Listen::Chip { mute }), case.seconds);
    assert_chip_close(case, case.chip_voice, &chip_voice.1, &chip_voice_ref);
}

fn assert_chip_close(case: &Case, label: &str, original: &[f32], rendered: &[f32]) {
    let corr = correlation(original, rendered);
    assert!(
        corr >= 0.98,
        "{} {label} chip reference drifted from the original, correlation {corr:.3}",
        case.label
    );
    let onset = onset_delta(original, rendered).expect("chip onset");
    assert!(
        onset <= 0.005,
        "{} {label} chip onset drifted by {onset:.4}s",
        case.label
    );
    let ratio = rms_ratio(original, rendered);
    assert!(
        (ratio - case.chip_gain).abs() <= 0.04,
        "{} {label} chip level ratio {ratio:.3} left the measured {:.3}",
        case.label,
        case.chip_gain
    );
    if let (Some(left), Some(right)) = (pitch_hz(original), pitch_hz(rendered)) {
        let cents = cents(left, right);
        assert!(
            cents <= 2.0,
            "{} {label} chip pitch drifted by {cents:.2} cents",
            case.label
        );
    }
}

fn assert_note_close(case: &Case, label: &str, original: &[f32], notes: &[f32]) {
    let onset = onset_delta(original, notes).expect("note onset");
    assert!(
        onset <= 0.015,
        "{} {label} note onset drifted by {onset:.4}s",
        case.label
    );
    let envelope = envelope_correlation(original, notes);
    assert!(
        envelope >= case.note_envelope,
        "{} {label} note envelope correlation {envelope:.3} fell below {:.2}",
        case.label,
        case.note_envelope
    );
    let held = rms(&notes[..frames(case.note_holds_until).min(notes.len())]);
    assert!(
        held > 0.01,
        "{} {label} note score went quiet before {:.2}s",
        case.label,
        case.note_holds_until
    );
    if let (Some(left), Some(right)) = (pitch_hz(original), pitch_hz(notes)) {
        let cents = cents(left, right);
        assert!(
            cents <= case.note_pitch_cents,
            "{} {label} note pitch drifted by {cents:.2} cents",
            case.label
        );
    } else if case.label != "spc" {
        panic!("{} {label} lost a pitched comparison", case.label);
    } else {
        let wave = correlation(original, notes).abs();
        assert!(
            wave >= 0.95,
            "spc {label} note waveform correlation {wave:.3} fell below 0.95"
        );
    }
}

enum Listen<'a> {
    Notes { keep: Option<&'a str> },
    Chip { mute: Vec<String> },
}

fn chip_reference(archive_bytes: &[u8]) -> Vec<f32> {
    let archive = Archive::open(archive_bytes.to_vec()).expect("archive");
    chip_reference_archive(&archive)
}

fn chip_reference_archive(archive: &Archive) -> Vec<f32> {
    render_archive(archive, Listen::Chip { mute: Vec::new() })
}

fn note_score(archive: &Archive, keep: Option<&str>) -> Vec<f32> {
    render_archive(archive, Listen::Notes { keep })
}

fn render_original(bytes: &[u8], name: &str, track: u32) -> Vec<f32> {
    let settings = ChipSettings {
        file: name.into(),
        mode: "song".into(),
        track,
        mute: Vec::new(),
        sample: None,
        overlap: "polyphonic".into(),
        release: "natural".into(),
        enhance: Default::default(),
    };
    chip::provide_file(name, bytes.to_vec());
    let rendered = chip::render(&settings, bytes, RATE).expect("original");
    mix(&rendered.left, &rendered.right)
}

fn render_archive(archive: &Archive, listen: Listen<'_>) -> Vec<f32> {
    let mut source = archive.playback_source(None).expect("source");
    match listen {
        Listen::Notes { keep } => {
            if let Some(keep) = keep {
                source = keep_only_calls(&source, &[keep, "chip"]);
            }
        }
        Listen::Chip { mute } => {
            source = unmute_chip(&source);
            source = keep_only_calls(&source, &["chip"]);
            if !mute.is_empty() {
                let list = mute
                    .iter()
                    .map(|name| format!("\"{name}\""))
                    .collect::<Vec<_>>()
                    .join(", ");
                source = source.replacen("\"track\": 1}", &format!("\"track\": 1, mute: [{list}]}}"), 1);
            }
        }
    }
    let package = SongPackage::compile(&source).unwrap_or_else(|error| panic!("compile {error}\n{source}"));
    let engine = crate::archive_audio::prepare(archive, &package, RATE).expect("prepare");
    let (left, right) = engine.render_stereo(package.score(), None);
    mix(&left, &right)
}

fn unmute_chip(source: &str) -> String {
    let Some(start) = source.find("const chipRef = Muted(") else {
        panic!("converted song has no muted chip reference");
    };
    let mut output = String::new();
    output.push_str(&source[..start]);
    output.push_str("const chipRef = ");
    let rest = &source[start + "const chipRef = Muted(".len()..];
    let mut depth = 1i32;
    let mut end = None;
    for (index, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let end = end.expect("muted chip reference");
    output.push_str(&rest[..end]);
    output.push_str(&rest[end + 1..]);
    output
}

fn keep_only_calls(source: &str, keep: &[&str]) -> String {
    source
        .lines()
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.ends_with("();") {
                let name = trimmed.trim_end_matches("();");
                if keep.contains(&name) {
                    line.to_string()
                } else {
                    format!("// {trimmed}")
                }
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn mix(left: &[f32], right: &[f32]) -> Vec<f32> {
    left.iter().zip(right).map(|(l, r)| 0.5 * (l + r)).collect()
}

fn trim(samples: &[f32], seconds: f64) -> Vec<f32> {
    samples[..frames(seconds).min(samples.len())].to_vec()
}

fn frames(seconds: f64) -> usize {
    (seconds * f64::from(RATE)).round() as usize
}

fn rms(pcm: &[f32]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    (pcm.iter().map(|sample| sample * sample).sum::<f32>() / pcm.len() as f32).sqrt()
}

fn threshold(pcm: &[f32]) -> f32 {
    let peak = pcm.iter().fold(0.0f32, |max, sample| max.max(sample.abs()));
    (peak * 0.02).max(0.002)
}

fn onset(pcm: &[f32]) -> Option<f64> {
    let threshold = threshold(pcm);
    pcm.iter()
        .position(|sample| sample.abs() >= threshold)
        .map(|index| index as f64 / f64::from(RATE))
}

fn audible_end(pcm: &[f32]) -> Option<f64> {
    let threshold = threshold(pcm);
    pcm.iter()
        .rposition(|sample| sample.abs() >= threshold)
        .map(|index| index as f64 / f64::from(RATE))
}

fn onset_delta(left: &[f32], right: &[f32]) -> Option<f64> {
    Some((onset(right)? - onset(left)?).abs())
}

fn pitch_hz(pcm: &[f32]) -> Option<f64> {
    let start = onset(pcm).map(|time| frames(time)).unwrap_or(0);
    let window = (RATE as usize / 8).min(pcm.len().saturating_sub(start));
    if window < 256 {
        return None;
    }
    let slice = pcm[start..start + window]
        .iter()
        .map(|sample| f64::from(*sample))
        .collect::<Vec<_>>();
    let estimate = detect_pitch(&slice, RATE, Some(40.0), Some(4_000.0));
    (estimate.frequency > 20.0 && estimate.confidence >= 0.4 && !estimate.is_noise).then_some(estimate.frequency)
}

fn cents(left: f64, right: f64) -> f64 {
    (1200.0 * (right / left).log2()).abs()
}

fn correlation(left: &[f32], right: &[f32]) -> f32 {
    let count = left.len().min(right.len());
    if count < 8 {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut aa = 0.0f64;
    let mut bb = 0.0f64;
    for index in 0..count {
        let x = f64::from(left[index]);
        let y = f64::from(right[index]);
        dot += x * y;
        aa += x * x;
        bb += y * y;
    }
    if aa <= 1e-12 || bb <= 1e-12 {
        0.0
    } else {
        (dot / (aa.sqrt() * bb.sqrt())) as f32
    }
}

fn envelope(pcm: &[f32]) -> Vec<f32> {
    let hop = (RATE as usize / 100).max(1);
    pcm.chunks(hop)
        .map(|chunk| rms(chunk))
        .collect()
}

fn envelope_correlation(left: &[f32], right: &[f32]) -> f32 {
    correlation(&envelope(left), &envelope(right))
}

fn rms_ratio(left: &[f32], right: &[f32]) -> f32 {
    let base = rms(left);
    if base <= 1e-6 { 0.0 } else { rms(right) / base }
}
