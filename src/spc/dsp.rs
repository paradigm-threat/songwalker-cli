//! Lightweight S-DSP voice tracker for note transcription.

use super::brr::decode_brr;
use super::cpu::SpcCpu;

#[derive(Clone, Debug)]
pub struct VoiceEvent {
    pub sample: u64,
    pub voice: u8,
    pub srcn: u8,
    pub pitch: u16,
    pub volume: u8,
    pub on: bool,
}

struct Voice {
    active: bool,
    srcn: u8,
    pitch: u16,
    volume: u8,
    position: f64,
    pcm_len: usize,
    loop_start: Option<usize>,
    on_index: usize,
}

#[derive(Clone, Debug)]
pub struct Motion {
    pub sample: u64,
    pub voice: u8,
    pub pitch: u16,
    pub volume: u8,
}

pub struct VoiceLog {
    pub events: Vec<VoiceEvent>,
    pub motion: Vec<Motion>,
    pub samples: u64,
}

pub fn log_voices(cpu: &mut SpcCpu, seconds: f64) -> VoiceLog {
    let target = (seconds * 32_000.0) as u64;
    let mut voices: [Voice; 8] = std::array::from_fn(|_| Voice {
        active: false,
        srcn: 0,
        pitch: 0,
        volume: 0,
        position: 0.0,
        pcm_len: 0,
        loop_start: None,
        on_index: 0,
    });
    let mut events = Vec::new();
    let mut motion = Vec::new();
    let mut last_motion = [(0u16, 0u8); 8];
    let mut sample = 0u64;
    while sample < target && !cpu.halted {
        let start_cycles = cpu.cycles;
        while cpu.cycles < start_cycles + 32 && !cpu.halted {
            cpu.step();
        }
        let kon = cpu.kon_writes;
        cpu.kon_writes = 0;
        let koff = cpu.dsp[0x5c];
        for index in 0..8 {
            let base = index * 0x10;
            let srcn = cpu.dsp[base + 4];
            let pitch = u16::from(cpu.dsp[base + 2]) | (u16::from(cpu.dsp[base + 3] & 0x3f) << 8);
            let volume = volume_of(cpu.dsp[base], cpu.dsp[base + 1]).max(cpu.dsp[base + 8] & 0x7f);
            let keyed = kon & (1 << index) != 0;
            let released = koff & (1 << index) != 0;
            let sounding = sample == 0
                && !released
                && (cpu.dsp[base + 8] != 0 || volume > 0 || pitch > 0);
            let voice = &mut voices[index];
            if voice.active && (released || srcn != voice.srcn) {
                patch_on(&mut events, voice);
                events.push(note_off(sample, index as u8, voice));
                voice.active = false;
            }
            if !voice.active && (keyed || sounding) && !released {
                if let Some((len, loop_start)) = sample_shape(&cpu.ram, cpu.dsp[0x5d], srcn) {
                    voice.active = true;
                    voice.srcn = srcn;
                    voice.pitch = pitch;
                    voice.volume = volume;
                    voice.position = 0.0;
                    voice.pcm_len = len;
                    voice.loop_start = loop_start;
                    voice.on_index = events.len();
                    events.push(VoiceEvent {
                        sample,
                        voice: index as u8,
                        srcn,
                        pitch: voice.pitch.max(1),
                        volume: voice.volume.max(1),
                        on: true,
                    });
                }
            } else if voice.active {
                if pitch != 0 {
                    voice.pitch = pitch;
                }
                voice.volume = volume;
                let previous = last_motion[index];
                if previous.0 != voice.pitch || previous.1.abs_diff(voice.volume) >= 2 || sample % 64 == 0 {
                    motion.push(Motion {
                        sample,
                        voice: index as u8,
                        pitch: voice.pitch.max(1),
                        volume: voice.volume,
                    });
                    last_motion[index] = (voice.pitch, voice.volume);
                }
                voice.position += voice.pitch.max(1) as f64 / 4096.0;
                if voice.position >= voice.pcm_len as f64 {
                    if let Some(loop_start) = voice.loop_start {
                        let span = (voice.pcm_len - loop_start).max(1) as f64;
                        voice.position = loop_start as f64 + (voice.position - voice.pcm_len as f64) % span;
                    } else {
                        patch_on(&mut events, voice);
                        events.push(note_off(sample, index as u8, voice));
                        voice.active = false;
                    }
                }
            }
        }
        sample += 1;
    }
    for (index, voice) in voices.iter().enumerate() {
        if voice.active {
            patch_on(&mut events, voice);
            events.push(note_off(sample, index as u8, voice));
        }
    }
    VoiceLog {
        events,
        motion,
        samples: sample,
    }
}

fn volume_of(left: u8, right: u8) -> u8 {
    (left as i8).unsigned_abs().max((right as i8).unsigned_abs())
}

fn patch_on(events: &mut [VoiceEvent], voice: &Voice) {
    if let Some(event) = events.get_mut(voice.on_index) {
        if event.pitch <= 1 {
            event.pitch = voice.pitch.max(1);
        }
        if event.volume == 0 {
            event.volume = voice.volume.max(1);
        }
    }
}

fn note_off(sample: u64, voice_index: u8, voice: &Voice) -> VoiceEvent {
    VoiceEvent {
        sample,
        voice: voice_index,
        srcn: voice.srcn,
        pitch: voice.pitch,
        volume: voice.volume,
        on: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spc::cpu::SpcCpu;
    use crate::spc::dump::parse_spc;

    #[test]
    fn logs_dkc_theme_voice_activity_when_the_dump_is_present() {
        let path = "/media/ari/HD/Music/spc-packs/Donkey Kong Country/dkc-01.spc";
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let dump = parse_spc(&bytes).unwrap();
        let mut cpu = SpcCpu::from_dump(&dump);
        let log = log_voices(&mut cpu, 8.0);
        let ons: Vec<_> = log.events.iter().filter(|event| event.on).collect();
        let last = ons.last().map(|event| event.sample).unwrap_or(0);
        let pitches: std::collections::BTreeSet<_> = ons.iter().map(|event| event.pitch).collect();
        assert!(ons.len() >= 8);
        assert!(last > 32_000, "voices stopped too early at sample {last}");
        assert!(pitches.len() >= 4, "expected changing pitches, got {pitches:?}");
    }

    #[test]
    fn captures_super_metroid_voice_volume_when_the_dump_is_present() {
        let path = "/media/ari/HD/Music/spc-packs/Super Metroid (USA)/sm-20.spc";
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let dump = parse_spc(&bytes).unwrap();
        let mut cpu = SpcCpu::from_dump(&dump);
        let mut max_vol = [0u8; 8];
        for _ in 0..64_000 {
            let start = cpu.cycles;
            while cpu.cycles < start + 32 && !cpu.halted {
                cpu.step();
            }
            for voice in 0..8 {
                let base = voice * 0x10;
                max_vol[voice] = max_vol[voice].max(volume_of(cpu.dsp[base], cpu.dsp[base + 1]));
            }
        }
        let log = {
            let dump = parse_spc(&bytes).unwrap();
            let mut cpu = SpcCpu::from_dump(&dump);
            log_voices(&mut cpu, 2.0)
        };
        let ons: Vec<_> = log.events.iter().filter(|event| event.on).cloned().collect();
        assert!(!ons.is_empty());
        assert!(ons.iter().any(|event| event.volume >= 8));
        assert!(ons.iter().any(|event| event.voice >= 4));
    }

    #[test]
    fn logs_brinstar_voice_activity_when_the_dump_is_present() {
        let path = "/media/ari/HD/Music/spc-packs/Super Metroid (USA)/sm-19.spc";
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let dump = parse_spc(&bytes).unwrap();
        let mut cpu = SpcCpu::from_dump(&dump);
        let log = log_voices(&mut cpu, 8.0);
        let ons: Vec<_> = log.events.iter().filter(|event| event.on).collect();
        let last = ons.last().map(|event| event.sample).unwrap_or(0);
        let pitches: std::collections::BTreeSet<_> = ons.iter().map(|event| event.pitch).collect();
        assert!(ons.len() >= 16, "expected sequenced Brinstar notes, got {}", ons.len());
        assert!(last > 32_000, "voices stopped too early at sample {last}");
        assert!(pitches.len() >= 4, "expected changing pitches, got {pitches:?}");
    }
}

fn sample_shape(ram: &[u8; 0x10000], dir_page: u8, srcn: u8) -> Option<(usize, Option<usize>)> {
    let entry = ((dir_page as usize) << 8) + srcn as usize * 4;
    if entry + 4 > ram.len() {
        return None;
    }
    let start = u16::from_le_bytes([ram[entry], ram[entry + 1]]);
    let loop_addr = u16::from_le_bytes([ram[entry + 2], ram[entry + 3]]);
    if start == 0 || start >= 0xffc0 {
        return None;
    }
    let mut data = Vec::new();
    let mut offset = start as usize;
    let mut loops = false;
    loop {
        if offset + 9 > ram.len() || data.len() > 0x10000 {
            return None;
        }
        data.extend_from_slice(&ram[offset..offset + 9]);
        loops |= ram[offset] & 0x02 != 0;
        let end = ram[offset] & 0x01 != 0;
        offset = (offset + 9) & 0xffff;
        if end {
            break;
        }
        if offset == start as usize {
            return None;
        }
    }
    let loop_offset = if loops {
        Some(loop_addr.wrapping_sub(start) as usize)
    } else {
        None
    };
    let decoded = decode_brr(&data, loop_offset.filter(|offset| offset % 9 == 0))?;
    Some((decoded.pcm.len(), decoded.loop_start.filter(|_| loops)))
}
