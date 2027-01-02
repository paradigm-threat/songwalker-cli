//! NSF and NSFe note logging for the stock 2A03 channels.

use super::cpu6502::{Bus, Cpu};
use super::write::{
    beat, digest, midi_from_hz, note_name, write_archive, Asset, CurvePoint, Note, SongArchive,
    VoiceScore,
};
use super::ConvertedSong;
use crate::spc::brr::wav_bytes;

const CPU_HZ: f64 = 1_789_773.0;
const LOG_HZ: u32 = 240;
const DMC_RATE: [u16; 16] = [
    428, 380, 340, 320, 286, 254, 226, 214, 190, 160, 142, 128, 106, 84, 72, 54,
];

pub fn list_songs(bytes: &[u8]) -> Result<Vec<String>, String> {
    let image = Image::parse(bytes)?;
    Ok((0..image.songs)
        .map(|index| {
            image
                .names
                .get(index)
                .cloned()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("Song {}", index + 1))
        })
        .collect())
}

pub fn convert(
    bytes: &[u8],
    name: &str,
    song: usize,
    seconds: Option<f64>,
) -> Result<ConvertedSong, String> {
    let image = Image::parse(bytes)?;
    if song >= image.songs {
        return Err(format!("NSF has no song {}", song + 1));
    }
    if image.nsf2_irq {
        return Err("NSF2 IRQ timing and non-returning INIT are not supported".into());
    }
    let track = (song + 1) as u32;
    let play = seconds
        .or_else(|| songwalker_core::chip::song_seconds(bytes, track).ok())
        .unwrap_or(20.0)
        .clamp(0.05, 600.0);
    let mut warnings = vec![
        "The note score uses oscillators and decoded samples. The muted chip track is the accurate listen.".into(),
        "Pulse duty changes restart the note. Sweep is written as pitch motion when the period moves.".into(),
    ];
    if image.version != 1 {
        warnings.push(format!(
            "NSF version {} was played with the version 1 INIT and PLAY model",
            image.version
        ));
    }
    if image.chip_flags != 0 {
        warnings.push(expansion_warning(image.chip_flags));
    }

    let log = log_song(&image, song, play)?;
    if log.halted {
        return Err(format!(
            "NSF CPU halted at ${:04X} on opcode ${:02X}",
            log.halt_pc, log.halt_opcode
        ));
    }

    let mut assets = Vec::new();
    let mut presets = Vec::new();
    let mut index_entries = Vec::new();
    let mut integrity = serde_json::Map::new();
    add_oscillator(
        &mut assets,
        &mut presets,
        &mut index_entries,
        &mut integrity,
        "pulse",
        "Pulse",
        "square",
    )?;
    add_oscillator(
        &mut assets,
        &mut presets,
        &mut index_entries,
        &mut integrity,
        "triangle",
        "Triangle",
        "triangle",
    )?;
    let noise = noise_wav()?;
    add_sample(
        &mut assets,
        &mut presets,
        &mut index_entries,
        &mut integrity,
        "noise",
        "Noise",
        "noise.wav",
        &noise,
        60,
        true,
    )?;
    for (index, pcm) in log.dmc.iter().enumerate() {
        if pcm.is_empty() {
            continue;
        }
        let wav = wav_bytes(pcm, 16_000)?;
        let file = format!("dmc-{index:02}.wav");
        add_sample(
            &mut assets,
            &mut presets,
            &mut index_entries,
            &mut integrity,
            &format!("dmc{index}"),
            &format!("DMC {index:02}"),
            &file,
            &wav,
            60,
            true,
        )?;
    }
    let index = serde_json::json!({
        "format": "songwalker-index",
        "version": 1,
        "name": "Nsf",
        "entries": index_entries,
        "integrity": integrity
    });
    let index_bytes = serde_json::to_vec_pretty(&index).map_err(|error| error.to_string())?;

    let source_name = source_file_name(name, bytes);
    let archive_song = SongArchive {
        game: image.game.clone(),
        song: image
            .names
            .get(song)
            .cloned()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| image.game.clone()),
        format: if bytes.starts_with(b"NSFE") { "NSFe".into() } else { "NSF".into() },
        source_name: source_name.clone(),
        source_bytes: bytes.to_vec(),
        song_index: song as u32,
        track,
        seconds: play,
        loop_seconds: None,
        library_alias: "Nsf".into(),
        index_bytes: Some(index_bytes),
        assets,
        presets,
        voices: log.voices,
        warnings,
        samples: serde_json::json!({ "dmc": log.dmc.len() }),
    };
    let (archive, report) = write_archive(&archive_song)?;
    Ok(ConvertedSong {
        archive,
        report,
        file_stem: super::safe_stem(&source_name),
    })
}

struct Image {
    version: u8,
    songs: usize,
    load: u16,
    init: u16,
    play: u16,
    ntsc_speed: u16,
    banks: [u8; 8],
    chip_flags: u8,
    game: String,
    names: Vec<String>,
    data: Vec<u8>,
    nsf2_irq: bool,
}

impl Image {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.starts_with(b"NSFE") {
            return parse_nsfe(bytes);
        }
        if bytes.len() < 0x80 || !bytes.starts_with(b"NESM\x1A") {
            return Err("File is not an NSF".into());
        }
        let version = bytes[5];
        let flags = if bytes.len() > 0x7c { bytes[0x7c] } else { 0 };
        Ok(Self {
            version,
            songs: bytes[6].max(1) as usize,
            load: u16::from_le_bytes([bytes[8], bytes[9]]),
            init: u16::from_le_bytes([bytes[0x0a], bytes[0x0b]]),
            play: u16::from_le_bytes([bytes[0x0c], bytes[0x0d]]),
            ntsc_speed: u16::from_le_bytes([bytes[0x6e], bytes[0x6f]]).max(1),
            banks: bytes[0x70..0x78].try_into().unwrap(),
            chip_flags: bytes[0x7b],
            game: text(&bytes[0x0e..0x2e]),
            names: Vec::new(),
            data: bytes[0x80..].to_vec(),
            nsf2_irq: version >= 2 && flags & 0x10 != 0,
        })
    }
}

fn parse_nsfe(bytes: &[u8]) -> Result<Image, String> {
    let mut cursor = 4;
    let mut info = None;
    let mut data = None;
    let mut names = Vec::new();
    while cursor + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[cursor..cursor + 4].try_into().unwrap()) as usize;
        let kind = &bytes[cursor + 4..cursor + 8];
        cursor += 8;
        if cursor + size > bytes.len() {
            return Err("NSFe chunk is truncated".into());
        }
        let chunk = &bytes[cursor..cursor + size];
        match kind {
            b"INFO" if chunk.len() >= 8 => info = Some(chunk.to_vec()),
            b"DATA" => data = Some(chunk.to_vec()),
            b"tlbl" => {
                names = chunk
                    .split(|byte| *byte == 0)
                    .map(|part| String::from_utf8_lossy(part).trim().to_string())
                    .filter(|name| !name.is_empty())
                    .collect();
            }
            b"NEND" => break,
            _ => {}
        }
        cursor += size;
    }
    let info = info.ok_or("NSFe is missing an INFO chunk")?;
    let data = data.ok_or("NSFe is missing a DATA chunk")?;
    let songs = if info.len() > 8 { info[8].max(1) as usize } else { 1 };
    Ok(Image {
        version: 1,
        songs,
        load: u16::from_le_bytes([info[0], info[1]]),
        init: u16::from_le_bytes([info[2], info[3]]),
        play: u16::from_le_bytes([info[4], info[5]]),
        ntsc_speed: 16666,
        banks: [0; 8],
        chip_flags: 0,
        game: String::new(),
        names,
        data,
        nsf2_irq: false,
    })
}

struct Log {
    voices: Vec<VoiceScore>,
    dmc: Vec<Vec<i16>>,
    halted: bool,
    halt_pc: u16,
    halt_opcode: u8,
}

fn log_song(image: &Image, song: usize, seconds: f64) -> Result<Log, String> {
    let mut machine = Machine::load(image);
    machine.cpu.a = song as u8;
    machine.cpu.x = 0;
    call(&mut machine, image.init)?;
    if machine.cpu.halted {
        return Ok(Log {
            voices: Vec::new(),
            dmc: Vec::new(),
            halted: true,
            halt_pc: machine.cpu.halt_pc,
            halt_opcode: machine.cpu.halt_opcode,
        });
    }
    let frames = (seconds * f64::from(LOG_HZ)).ceil() as u64;
    let cycles_per = (CPU_HZ * f64::from(image.ntsc_speed) / 1_000_000.0).max(1.0);
    let mut voices = empty_voices();
    let mut dmc_bank = Vec::new();
    for frame in 0..frames {
        call(&mut machine, image.play)?;
        if machine.cpu.halted {
            break;
        }
        let until = machine.cpu.cycles + cycles_per as u64;
        while machine.cpu.cycles < until && !machine.cpu.halted {
            step_machine(&mut machine);
            machine.clock_apu();
        }
        capture(&machine, frame, &mut voices, &mut dmc_bank);
    }
    finish_voices(&mut voices, frames);
    Ok(Log {
        voices: voices.into_iter().map(|(voice, _)| voice).collect(),
        dmc: dmc_bank,
        halted: machine.cpu.halted,
        halt_pc: machine.cpu.halt_pc,
        halt_opcode: machine.cpu.halt_opcode,
    })
}

fn step_machine(machine: &mut Machine) {
    let mut cpu = std::mem::replace(&mut machine.cpu, Cpu::new(0));
    cpu.step(machine);
    machine.cpu = cpu;
}

fn call(machine: &mut Machine, addr: u16) -> Result<(), String> {
    let start_sp = machine.cpu.sp;
    machine.cpu.write_return();
    machine.push_sentinel();
    machine.cpu.pc = addr;
    let limit = machine.cpu.cycles + 2_000_000;
    while !(machine.cpu.pc == 0 && machine.cpu.sp == start_sp)
        && machine.cpu.cycles < limit
        && !machine.cpu.halted
    {
        step_machine(machine);
    }
    if machine.cpu.cycles >= limit && machine.cpu.pc != 0 {
        return Err(format!("NSF routine at ${addr:04X} did not return"));
    }
    Ok(())
}

struct Machine {
    cpu: Cpu,
    ram: [u8; 0x800],
    wram: [u8; 0x2000],
    rom: Vec<u8>,
    load: u16,
    banks: [u8; 8],
    banked: bool,
    regs: [u8; 0x18],
    enabled: u8,
    pulse: [Pulse; 2],
    triangle_period: u16,
    triangle_on: bool,
    noise_on: bool,
    noise_volume: u8,
    dmc_on: bool,
    dmc_addr: u16,
    dmc_len: u16,
    dmc_rate: u8,
    dmc_bits: u8,
    dmc_shift: u8,
    dmc_level: i16,
    dmc_pcm: Vec<i16>,
}

#[derive(Clone, Copy)]
struct Pulse {
    period: u16,
    volume: u8,
    duty: u8,
    on: bool,
}

impl Machine {
    fn load(image: &Image) -> Self {
        let banked = image.banks.iter().any(|bank| *bank != 0);
        let mut machine = Self {
            cpu: Cpu::new(image.init),
            ram: [0; 0x800],
            wram: [0; 0x2000],
            rom: image.data.clone(),
            load: image.load,
            banks: image.banks,
            banked,
            regs: [0; 0x18],
            enabled: 0,
            pulse: [Pulse { period: 0, volume: 0, duty: 2, on: false }; 2],
            triangle_period: 0,
            triangle_on: false,
            noise_on: false,
            noise_volume: 0,
            dmc_on: false,
            dmc_addr: 0xc000,
            dmc_len: 0,
            dmc_rate: 0,
            dmc_bits: 0,
            dmc_shift: 0,
            dmc_level: 0,
            dmc_pcm: Vec::new(),
        };
        if banked {
            machine.banks = image.banks;
        }
        machine
    }

    fn clock_apu(&mut self) {
        self.pulse[0].period = u16::from(self.regs[2]) | (u16::from(self.regs[3] & 7) << 8);
        self.pulse[0].volume = if self.regs[0] & 0x10 != 0 {
            self.regs[0] & 0x0f
        } else {
            self.regs[0] & 0x0f
        };
        self.pulse[0].duty = self.regs[0] >> 6;
        self.pulse[0].on = self.enabled & 1 != 0 && self.pulse[0].volume > 0 && self.pulse[0].period >= 8;
        self.pulse[1].period = u16::from(self.regs[6]) | (u16::from(self.regs[7] & 7) << 8);
        self.pulse[1].volume = self.regs[4] & 0x0f;
        self.pulse[1].duty = self.regs[4] >> 6;
        self.pulse[1].on = self.enabled & 2 != 0 && self.pulse[1].volume > 0 && self.pulse[1].period >= 8;
        self.triangle_period = u16::from(self.regs[0x0a]) | (u16::from(self.regs[0x0b] & 7) << 8);
        self.triangle_on = self.enabled & 4 != 0 && self.triangle_period >= 2 && self.regs[8] & 0x7f != 0;
        self.noise_volume = self.regs[0x0c] & 0x0f;
        self.noise_on = self.enabled & 8 != 0 && self.noise_volume > 0;
        if self.regs[0x15] != self.enabled {
            self.enabled = self.regs[0x15];
        }
    }

    fn push_sentinel(&mut self) {
        self.write(0x0100 | u16::from(self.cpu.sp), 0xff);
        self.cpu.sp = self.cpu.sp.wrapping_sub(1);
        self.write(0x0100 | u16::from(self.cpu.sp), 0xff);
        self.cpu.sp = self.cpu.sp.wrapping_sub(1);
    }

    fn rom_byte(&self, addr: u16) -> u8 {
        let offset = if self.banked {
            let bank = self.banks[((addr - 0x8000) / 0x1000) as usize] as usize;
            bank * 0x1000 + (addr as usize & 0x0fff)
        } else {
            addr.wrapping_sub(self.load) as usize
        };
        self.rom.get(offset).copied().unwrap_or(0)
    }
}

impl Bus for Machine {
    fn read(&mut self, addr: u16) -> u8 {
        match addr {
            0x0000..=0x1fff => self.ram[(addr & 0x07ff) as usize],
            0x4000..=0x4017 => self.regs[(addr - 0x4000) as usize],
            0x6000..=0x7fff => self.wram[(addr - 0x6000) as usize],
            0x8000..=0xffff => self.rom_byte(addr),
            _ => 0,
        }
    }

    fn write(&mut self, addr: u16, value: u8) {
        match addr {
            0x0000..=0x1fff => self.ram[(addr & 0x07ff) as usize] = value,
            0x4000..=0x4013 => {
                self.regs[(addr - 0x4000) as usize] = value;
                if addr == 0x4010 {
                    self.dmc_rate = value & 0x0f;
                }
                if addr == 0x4012 {
                    self.dmc_addr = 0xc000 | (u16::from(value) << 6);
                }
                if addr == 0x4013 {
                    self.dmc_len = (u16::from(value) << 4) + 1;
                }
            }
            0x4015 => {
                self.enabled = value;
                self.regs[0x15] = value;
                if value & 0x10 != 0 {
                    self.start_dmc();
                } else {
                    self.dmc_on = false;
                }
            }
            0x5ff8..=0x5fff if self.banked => {
                self.banks[(addr - 0x5ff8) as usize] = value;
            }
            0x6000..=0x7fff => self.wram[(addr - 0x6000) as usize] = value,
            _ => {}
        }
    }
}

impl Machine {
    fn start_dmc(&mut self) {
        self.dmc_on = true;
        self.dmc_pcm.clear();
        let mut addr = self.dmc_addr;
        let mut level = 64i16;
        for _ in 0..self.dmc_len {
            let byte = self.rom_byte(addr);
            addr = if addr == 0xffff { 0x8000 } else { addr + 1 };
            for bit in 0..8 {
                if byte & (1 << bit) != 0 {
                    level = (level + 2).min(127);
                } else {
                    level = (level - 2).max(0);
                }
                self.dmc_pcm.push((level - 64) * 256);
            }
        }
        let _ = DMC_RATE[self.dmc_rate as usize];
    }
}

struct OpenNote {
    start: u64,
    midi: u8,
    bend0: f64,
    instrument: String,
    velocity: u8,
}

fn empty_voices() -> Vec<(VoiceScore, Option<OpenNote>)> {
    ["square1", "square2", "triangle", "noise", "dmc"]
        .into_iter()
        .map(|name| {
            (
                VoiceScore {
                    name: name.into(),
                    comment: format!("{name} from the 2A03 log"),
                    notes: Vec::new(),
                    pitch_bend: Vec::new(),
                    expression: Vec::new(),
                },
                None,
            )
        })
        .collect()
}

fn capture(
    machine: &Machine,
    frame: u64,
    voices: &mut [(VoiceScore, Option<OpenNote>)],
    dmc_bank: &mut Vec<Vec<i16>>,
) {
    let pulses = [
        (machine.pulse[0], "pulse"),
        (machine.pulse[1], "pulse"),
    ];
    for (index, (pulse, instrument)) in pulses.into_iter().enumerate() {
        let hz = if pulse.period >= 8 {
            CPU_HZ / (16.0 * f64::from(pulse.period + 1))
        } else {
            0.0
        };
        follow_tone(
            &mut voices[index],
            frame,
            pulse.on,
            hz,
            pulse.volume.saturating_mul(8),
            instrument,
        );
    }
    let tri_hz = if machine.triangle_period >= 2 {
        CPU_HZ / (32.0 * f64::from(machine.triangle_period + 1))
    } else {
        0.0
    };
    follow_tone(
        &mut voices[2],
        frame,
        machine.triangle_on,
        tri_hz,
        if machine.triangle_on { 96 } else { 0 },
        "triangle",
    );
    follow_hit(
        &mut voices[3],
        frame,
        machine.noise_on,
        machine.noise_volume.saturating_mul(8),
        "noise",
        48,
    );
    if machine.dmc_on && !machine.dmc_pcm.is_empty() {
        if dmc_bank.last().map(|pcm| pcm != &machine.dmc_pcm).unwrap_or(true) {
            dmc_bank.push(machine.dmc_pcm.clone());
        }
        let slot = dmc_bank.len().saturating_sub(1);
        follow_hit(
            &mut voices[4],
            frame,
            true,
            100,
            &format!("dmc{slot}"),
            60,
        );
    } else {
        follow_hit(&mut voices[4], frame, false, 0, "dmc0", 60);
    }
}

fn follow_tone(
    voice: &mut (VoiceScore, Option<OpenNote>),
    frame: u64,
    on: bool,
    hz: f64,
    volume: u8,
    instrument: &str,
) {
    let pitch = midi_from_hz(hz);
    match (&mut voice.1, on, pitch) {
        (slot @ None, true, Some((midi, cents))) => {
            *slot = Some(OpenNote {
                start: frame,
                midi,
                bend0: cents / 100.0,
                instrument: instrument.into(),
                velocity: 127,
            });
        }
        (Some(open), true, Some((midi, cents))) if midi.abs_diff(open.midi) > 1 => {
            close_note(voice, frame);
            voice.1 = Some(OpenNote {
                start: frame,
                midi,
                bend0: cents / 100.0,
                instrument: instrument.into(),
                velocity: 127,
            });
        }
        (Some(open), true, Some((midi, cents))) => {
            let bend = (f64::from(midi) + cents / 100.0) - (f64::from(open.midi) + open.bend0);
            voice.0.pitch_bend.push(CurvePoint {
                beat: beat(frame, LOG_HZ),
                value: bend,
            });
            voice.0.expression.push(CurvePoint {
                beat: beat(frame, LOG_HZ),
                value: f64::from(volume) / 127.0,
            });
        }
        (Some(_), _, _) => close_note(voice, frame),
        _ => {}
    }
}

fn follow_hit(
    voice: &mut (VoiceScore, Option<OpenNote>),
    frame: u64,
    on: bool,
    _volume: u8,
    instrument: &str,
    midi: u8,
) {
    match (&voice.1, on) {
        (None, true) => {
            voice.1 = Some(OpenNote {
                start: frame,
                midi,
                bend0: 0.0,
                instrument: instrument.into(),
                velocity: 127,
            });
        }
        (Some(_), false) => close_note(voice, frame),
        _ => {}
    }
}

fn close_note(voice: &mut (VoiceScore, Option<OpenNote>), frame: u64) {
    if let Some(open) = voice.1.take() {
        let start = beat(open.start, LOG_HZ);
        let gate = (beat(frame, LOG_HZ) - start).max(0.0001);
        voice.0.notes.push(Note {
            start,
            gate,
            name: note_name(open.midi),
            velocity: open.velocity,
            instrument: open.instrument,
        });
    }
}

fn finish_voices(voices: &mut [(VoiceScore, Option<OpenNote>)], frames: u64) {
    for voice in voices.iter_mut() {
        close_note(voice, frames);
    }
}

fn add_oscillator(
    assets: &mut Vec<Asset>,
    presets: &mut Vec<(String, String)>,
    entries: &mut Vec<serde_json::Value>,
    integrity: &mut serde_json::Map<String, serde_json::Value>,
    constant: &str,
    name: &str,
    waveform: &str,
) -> Result<(), String> {
    let preset = serde_json::json!({
        "format": "songwalker-preset",
        "version": 1,
        "name": name,
        "category": "oscillator",
        "node": { "type": "oscillator", "config": { "waveform": waveform } }
    });
    let bytes = serde_json::to_vec_pretty(&preset).map_err(|error| error.to_string())?;
    let path = format!("library/{constant}.json");
    integrity.insert(format!("{constant}.json"), serde_json::Value::String(digest(&bytes)));
    entries.push(serde_json::json!({
        "type": "preset",
        "name": name,
        "path": format!("{constant}.json"),
        "category": "oscillator"
    }));
    assets.push(Asset {
        path: path.clone(),
        reference: format!("./{path}"),
        bytes,
    });
    presets.push((constant.into(), name.into()));
    Ok(())
}

fn add_sample(
    assets: &mut Vec<Asset>,
    presets: &mut Vec<(String, String)>,
    entries: &mut Vec<serde_json::Value>,
    integrity: &mut serde_json::Map<String, serde_json::Value>,
    constant: &str,
    name: &str,
    wav_name: &str,
    wav: &[u8],
    root: u8,
    one_shot: bool,
) -> Result<(), String> {
    let wav_hash = digest(wav);
    let preset = serde_json::json!({
        "format": "songwalker-preset",
        "version": 1,
        "name": name,
        "category": "sampler",
        "node": {
            "type": "sampler",
            "config": {
                "oneShot": one_shot,
                "zones": [{
                    "keyRange": { "low": 0, "high": 127 },
                    "pitch": { "rootNote": root, "fineTuneCents": 0, "fixedPitch": true },
                    "sampleRate": 16000,
                    "audio": { "type": "external", "path": wav_name, "codec": "wav", "sha256": wav_hash }
                }]
            }
        }
    });
    let bytes = serde_json::to_vec_pretty(&preset).map_err(|error| error.to_string())?;
    let preset_name = format!("{constant}.json");
    integrity.insert(preset_name.clone(), serde_json::Value::String(digest(&bytes)));
    integrity.insert(wav_name.into(), serde_json::Value::String(wav_hash));
    entries.push(serde_json::json!({
        "type": "preset",
        "name": name,
        "path": preset_name,
        "category": "sampler"
    }));
    assets.push(Asset {
        path: format!("library/{preset_name}"),
        reference: format!("./library/{preset_name}"),
        bytes,
    });
    assets.push(Asset {
        path: format!("library/{wav_name}"),
        reference: format!("./library/{wav_name}"),
        bytes: wav.to_vec(),
    });
    presets.push((constant.into(), name.into()));
    Ok(())
}

fn noise_wav() -> Result<Vec<u8>, String> {
    let mut pcm = Vec::with_capacity(1600);
    let mut lfsr = 1u16;
    for _ in 0..1600 {
        let bit = (lfsr ^ (lfsr >> 1)) & 1;
        lfsr = (lfsr >> 1) | (bit << 14);
        pcm.push(if lfsr & 1 == 0 { 8000 } else { -8000 });
    }
    wav_bytes(&pcm, 16_000)
}

fn expansion_warning(flags: u8) -> String {
    let mut chips = Vec::new();
    for (bit, name) in [
        (0, "VRC6"),
        (1, "VRC7"),
        (2, "FDS"),
        (3, "MMC5"),
        (4, "Namco 163"),
        (5, "Sunsoft 5B"),
    ] {
        if flags & (1 << bit) != 0 {
            chips.push(name);
        }
    }
    format!(
        "Expansion voices ({}) stay on the chip track until each logger exists",
        chips.join(", ")
    )
}

fn source_file_name(name: &str, bytes: &[u8]) -> String {
    if bytes.starts_with(b"NSFE") || name.ends_with(".nsfe") {
        "song.nsfe".into()
    } else {
        "song.nsf".into()
    }
}

fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

// Keep finish_voices available to the logger.
#[allow(dead_code)]
fn voices_only(voices: Vec<(VoiceScore, Option<OpenNote>)>) -> Vec<VoiceScore> {
    voices.into_iter().map(|(voice, _)| voice).collect()
}

pub fn take_voices(log_voices: Vec<VoiceScore>) -> Vec<VoiceScore> {
    log_voices
}
