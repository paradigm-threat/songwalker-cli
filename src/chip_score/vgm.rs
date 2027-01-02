//! VGM and VGZ register logging. PSG first, then YM2612 key events.

use super::listen;
use super::write::{beat, midi_from_hz, note_name, CurvePoint, Note, VoiceScore};
use super::ConvertedSong;
use flate2::read::GzDecoder;
use std::io::Read;

const VGM_HZ: u32 = 44_100;

pub fn convert(
    bytes: &[u8],
    name: &str,
    song: usize,
    seconds: Option<f64>,
) -> Result<ConvertedSong, String> {
    let data = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut decoded = Vec::new();
        GzDecoder::new(bytes)
            .read_to_end(&mut decoded)
            .map_err(|error| error.to_string())?;
        decoded
    } else {
        bytes.to_vec()
    };
    if !data.starts_with(b"Vgm ") {
        return Err("File is not a VGM".into());
    }
    let log = log_vgm(&data, seconds)?;
    if log.voices.iter().all(|voice| voice.notes.is_empty()) {
        return listen::convert_logged(bytes, &data, name, song, seconds, log.voices, log.warnings, "VGM");
    }
    listen::convert_logged(bytes, &data, name, song, seconds, log.voices, log.warnings, "VGM")
}

struct VgmLog {
    voices: Vec<VoiceScore>,
    warnings: Vec<String>,
}

fn log_vgm(data: &[u8], seconds: Option<f64>) -> Result<VgmLog, String> {
    if data.len() < 0x40 {
        return Err("VGM header is truncated".into());
    }
    let version = u32::from_le_bytes(data[8..12].try_into().unwrap());
    let psg_clock = u32::from_le_bytes(data[0x0c..0x10].try_into().unwrap());
    let ym_clock = if data.len() >= 0x30 {
        u32::from_le_bytes(data[0x2c..0x30].try_into().unwrap())
    } else {
        0
    };
    let data_offset = if version >= 0x150 && data.len() >= 0x38 {
        let relative = u32::from_le_bytes(data[0x34..0x38].try_into().unwrap()) as usize;
        if relative == 0 { 0x40 } else { 0x34 + relative }
    } else {
        0x40
    };
    if data_offset >= data.len() {
        return Err("VGM has no command stream".into());
    }
    let total = u32::from_le_bytes(data[0x18..0x1c].try_into().unwrap());
    let limit = seconds
        .map(|value| (value * f64::from(VGM_HZ)) as u32)
        .unwrap_or(if total == 0 { VGM_HZ * 20 } else { total });

    let mut psg = Psg::new(psg_clock.max(1));
    let mut fm = Ym2612::default();
    let mut warnings = Vec::new();
    if psg_clock == 0 && ym_clock == 0 {
        warnings.push("VGM has no SN76489 or YM2612 clock; the chip track is the listen".into());
    }
    if ym_clock != 0 {
        warnings.push("YM2612 notes follow key-on, block, and F-number. Operators and DAC are approximated.".into());
    }

    let mut cursor = data_offset;
    let mut samples = 0u32;
    while cursor < data.len() && samples < limit {
        let command = data[cursor];
        cursor += 1;
        match command {
            0x50 => {
                let value = *data.get(cursor).ok_or("VGM PSG write is truncated")?;
                cursor += 1;
                psg.write(value, samples);
            }
            0x52 | 0x53 => {
                let reg = *data.get(cursor).ok_or("VGM YM2612 write is truncated")?;
                let value = *data.get(cursor + 1).ok_or("VGM YM2612 write is truncated")?;
                cursor += 2;
                fm.write(command == 0x53, reg, value, samples);
            }
            0x61 => {
                let wait = u16::from_le_bytes([
                    *data.get(cursor).ok_or("VGM wait is truncated")?,
                    *data.get(cursor + 1).ok_or("VGM wait is truncated")?,
                ]);
                cursor += 2;
                samples = samples.saturating_add(u32::from(wait));
            }
            0x62 => samples = samples.saturating_add(735),
            0x63 => samples = samples.saturating_add(882),
            0x70..=0x7f => samples = samples.saturating_add(u32::from(command & 0x0f) + 1),
            0x66 => break,
            0x67 => {
                cursor += 2;
                let size = u32::from_le_bytes(
                    data.get(cursor..cursor + 4)
                        .ok_or("VGM data block is truncated")?
                        .try_into()
                        .unwrap(),
                ) as usize;
                cursor += 4 + size;
            }
            0xe0 => cursor += 4,
            0x4f | 0x4e => cursor += 1,
            other if (0x30..=0x3f).contains(&other) => cursor += 1,
            other if (0x40..=0x4e).contains(&other) => cursor += 2,
            other if (0x51..=0x5f).contains(&other) => cursor += 2,
            other if (0xa0..=0xbf).contains(&other) => cursor += 2,
            other if (0xc0..=0xdf).contains(&other) => cursor += 3,
            other if (0xe1..=0xff).contains(&other) => cursor += 4,
            other => {
                warnings.push(format!("Stopped at unsupported VGM command ${other:02X}"));
                break;
            }
        }
        psg.mark(samples.min(limit));
        fm.mark(samples.min(limit));
    }
    psg.finish(samples.min(limit));
    fm.finish(samples.min(limit));
    let mut voices = psg.voices;
    voices.extend(fm.voices);
    Ok(VgmLog { voices, warnings })
}

struct Psg {
    clock: u32,
    latch: u8,
    tone: [u16; 3],
    volume: [u8; 4],
    voices: Vec<VoiceScore>,
    open: [Option<Open>; 4],
}

struct Open {
    start: u32,
    midi: u8,
}

impl Psg {
    fn new(clock: u32) -> Self {
        let names = ["psg1", "psg2", "psg3", "psgNoise"];
        Self {
            clock,
            latch: 0,
            tone: [0; 3],
            volume: [15; 4],
            voices: names
                .into_iter()
                .map(|name| VoiceScore {
                    name: name.into(),
                    comment: format!("{name} from the VGM PSG log"),
                    notes: Vec::new(),
                    pitch_bend: Vec::new(),
                    expression: Vec::new(),
                })
                .collect(),
            open: [None, None, None, None],
        }
    }

    fn write(&mut self, value: u8, sample: u32) {
        if value & 0x80 != 0 {
            self.latch = value;
            let channel = ((value >> 5) & 3) as usize;
            if value & 0x10 != 0 {
                self.volume[channel] = value & 0x0f;
            } else if channel < 3 {
                self.tone[channel] = (self.tone[channel] & 0x3f0) | u16::from(value & 0x0f);
            }
        } else {
            let channel = ((self.latch >> 5) & 3) as usize;
            if self.latch & 0x10 != 0 {
                self.volume[channel] = value & 0x0f;
            } else if channel < 3 {
                self.tone[channel] = (self.tone[channel] & 0x00f) | (u16::from(value & 0x3f) << 4);
            }
        }
        self.mark(sample);
    }

    fn mark(&mut self, sample: u32) {
        for channel in 0..3 {
            let period = self.tone[channel].max(1);
            let hz = f64::from(self.clock) / (32.0 * f64::from(period));
            let on = self.volume[channel] < 15 && hz > 8.0;
            self.follow(channel, sample, on, hz, 15 - self.volume[channel]);
        }
        let noise_on = self.volume[3] < 15;
        self.follow(3, sample, noise_on, 110.0, 15 - self.volume[3]);
    }

    fn follow(&mut self, channel: usize, sample: u32, on: bool, hz: f64, level: u8) {
        let pitch = midi_from_hz(hz);
        match (self.open[channel].as_ref().map(|open| open.midi), on, pitch) {
            (None, true, Some((midi, _))) => {
                self.open[channel] = Some(Open { start: sample, midi });
            }
            (Some(midi), true, Some((next, cents))) if next.abs_diff(midi) > 1 => {
                self.close(channel, sample);
                self.open[channel] = Some(Open { start: sample, midi: next });
                let _ = cents;
            }
            (Some(midi), true, Some((next, cents))) => {
                self.voices[channel].pitch_bend.push(CurvePoint {
                    beat: beat(u64::from(sample), VGM_HZ),
                    value: f64::from(next) + cents / 100.0 - f64::from(midi),
                });
                self.voices[channel].expression.push(CurvePoint {
                    beat: beat(u64::from(sample), VGM_HZ),
                    value: f64::from(level) / 15.0,
                });
            }
            (Some(_), _, _) => self.close(channel, sample),
            _ => {}
        }
    }

    fn close(&mut self, channel: usize, sample: u32) {
        if let Some(open) = self.open[channel].take() {
            let start = beat(u64::from(open.start), VGM_HZ);
            self.voices[channel].notes.push(Note {
                start,
                gate: (beat(u64::from(sample), VGM_HZ) - start).max(0.0001),
                name: note_name(open.midi),
                velocity: 100,
                instrument: if channel == 3 { "noise".into() } else { "pulse".into() },
            });
        }
    }

    fn finish(&mut self, sample: u32) {
        for channel in 0..4 {
            self.close(channel, sample);
        }
    }
}

#[derive(Default)]
struct Ym2612 {
    fnum: [[u16; 3]; 2],
    block: [[u8; 3]; 2],
    voices: Vec<VoiceScore>,
    open: [Option<Open>; 6],
    ready: bool,
}

impl Ym2612 {
    fn ensure(&mut self) {
        if self.ready {
            return;
        }
        self.voices = (1..=6)
            .map(|index| VoiceScore {
                name: format!("fm{index}"),
                comment: format!("YM2612 channel {index}"),
                notes: Vec::new(),
                pitch_bend: Vec::new(),
                expression: Vec::new(),
            })
            .collect();
        self.ready = true;
    }

    fn write(&mut self, port1: bool, reg: u8, value: u8, sample: u32) {
        self.ensure();
        let port = usize::from(port1);
        if (0xa0..=0xa2).contains(&reg) {
            let channel = (reg - 0xa0) as usize;
            self.fnum[port][channel] = (self.fnum[port][channel] & 0x700) | u16::from(value);
        } else if (0xa4..=0xa6).contains(&reg) {
            let channel = (reg - 0xa4) as usize;
            self.fnum[port][channel] = (self.fnum[port][channel] & 0x0ff) | (u16::from(value & 7) << 8);
            self.block[port][channel] = (value >> 3) & 7;
        } else if reg == 0x28 {
            let channel = match value & 7 {
                0..=2 => value & 7,
                4..=6 => (value & 3) + 3,
                _ => return,
            } as usize;
            let on = value & 0xf0 != 0;
            self.key(channel, on, sample);
        }
        self.mark(sample);
    }

    fn key(&mut self, channel: usize, on: bool, sample: u32) {
        if !on {
            self.close(channel, sample);
            return;
        }
        let port = usize::from(channel >= 3);
        let local = channel % 3;
        let hz = ym_hz(self.fnum[port][local], self.block[port][local]);
        if let Some((midi, _)) = midi_from_hz(hz) {
            self.close(channel, sample);
            self.open[channel] = Some(Open { start: sample, midi });
        }
    }

    fn mark(&mut self, sample: u32) {
        if !self.ready {
            return;
        }
        for channel in 0..6 {
            let Some(open) = self.open[channel].as_ref() else { continue };
            let port = usize::from(channel >= 3);
            let local = channel % 3;
            let hz = ym_hz(self.fnum[port][local], self.block[port][local]);
            if let Some((midi, cents)) = midi_from_hz(hz) {
                self.voices[channel].pitch_bend.push(CurvePoint {
                    beat: beat(u64::from(sample), VGM_HZ),
                    value: f64::from(midi) + cents / 100.0 - f64::from(open.midi),
                });
            }
        }
    }

    fn close(&mut self, channel: usize, sample: u32) {
        if !self.ready {
            return;
        }
        if let Some(open) = self.open[channel].take() {
            let start = beat(u64::from(open.start), VGM_HZ);
            self.voices[channel].notes.push(Note {
                start,
                gate: (beat(u64::from(sample), VGM_HZ) - start).max(0.0001),
                name: note_name(open.midi),
                velocity: 100,
                instrument: "pulse".into(),
            });
        }
    }

    fn finish(&mut self, sample: u32) {
        if self.ready {
            for channel in 0..6 {
                self.close(channel, sample);
            }
        }
    }
}

fn ym_hz(fnum: u16, block: u8) -> f64 {
    let clock = 7_670_454.0;
    f64::from(fnum) * clock / (144.0 * 2f64.powi(21 - i32::from(block.min(7))))
}
