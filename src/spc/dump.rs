//! SPC snapshot parsing and sample-directory extraction.

use super::brr::{DecodedSample, decode_brr};

pub const SAMPLE_RATE: u32 = 32_000;
const MAGIC: &[u8] = b"SNES-SPC700 Sound File Data v0.30";

#[derive(Clone, Debug)]
pub struct SpcDump {
    pub song: String,
    pub game: String,
    pub seconds: Option<u32>,
    pub pc: u16,
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub psw: u8,
    pub sp: u8,
    pub ram: [u8; 0x10000],
    pub dsp: [u8; 128],
    pub ipl: [u8; 64],
}

#[derive(Clone, Debug)]
pub struct ExtractedSample {
    pub srcn: u8,
    #[allow(dead_code)]
    pub start: u16,
    pub decoded: DecodedSample,
    pub loops: bool,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .split('\0')
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

pub fn parse_spc(bytes: &[u8]) -> Result<SpcDump, String> {
    if bytes.len() < 0x10180 {
        return Err("SPC file is truncated".into());
    }
    if &bytes[..33] != MAGIC {
        return Err("File is not an SPC snapshot".into());
    }
    let mut ram = [0u8; 0x10000];
    ram.copy_from_slice(&bytes[0x100..0x10100]);
    let mut dsp = [0u8; 128];
    dsp.copy_from_slice(&bytes[0x10100..0x10180]);
    let mut ipl = [0u8; 64];
    if bytes.len() >= 0x10200 {
        ipl.copy_from_slice(&bytes[0x101c0..0x10200]);
    } else {
        ipl.copy_from_slice(&IPL_ROM);
    }
    let seconds = if bytes[0x23] == 0x1a {
        let digits = text(&bytes[0xa9..0xac]);
        digits.parse().ok().filter(|value| *value > 0)
    } else {
        None
    };
    Ok(SpcDump {
        song: text(&bytes[0x2e..0x4e]),
        game: text(&bytes[0x4e..0x6e]),
        seconds,
        pc: u16::from_le_bytes([bytes[0x25], bytes[0x26]]),
        a: bytes[0x27],
        x: bytes[0x28],
        y: bytes[0x29],
        psw: bytes[0x2a],
        sp: bytes[0x2b],
        ram,
        dsp,
        ipl,
    })
}

fn read_brr(ram: &[u8; 0x10000], start: u16) -> Option<(Vec<u8>, bool)> {
    let mut data = Vec::new();
    let mut offset = start as usize;
    let mut loops = false;
    loop {
        if offset + 9 > ram.len() || data.len() > 0x10000 {
            return None;
        }
        let block = &ram[offset..offset + 9];
        data.extend_from_slice(block);
        loops |= block[0] & 0x02 != 0;
        offset = (offset + 9) & 0xffff;
        if block[0] & 0x01 != 0 {
            break;
        }
        if offset == start as usize {
            return None;
        }
    }
    Some((data, loops))
}

pub fn extract_samples(dump: &SpcDump) -> Vec<ExtractedSample> {
    let dir = (dump.dsp[0x5d] as usize) << 8;
    let mut candidates = Vec::new();
    for srcn in 0..=255u8 {
        let entry = dir + srcn as usize * 4;
        if entry + 4 > dump.ram.len() {
            break;
        }
        let start = u16::from_le_bytes([dump.ram[entry], dump.ram[entry + 1]]);
        let loop_addr = u16::from_le_bytes([dump.ram[entry + 2], dump.ram[entry + 3]]);
        candidates.push((srcn, start, loop_addr));
    }
    let bound = candidates
        .iter()
        .map(|(_, start, _)| *start as usize)
        .filter(|start| *start > dir && *start < 0xffc0)
        .min()
        .unwrap_or(dir + 256 * 4);
    let count = ((bound.saturating_sub(dir)) / 4).clamp(1, 256);
    let mut samples = Vec::new();
    for (srcn, start, loop_addr) in candidates.into_iter().take(count) {
        if start == 0 || start >= 0xffc0 {
            continue;
        }
        let Some((brr, loops)) = read_brr(&dump.ram, start) else {
            continue;
        };
        let loop_offset = if loops {
            Some(loop_addr.wrapping_sub(start) as usize)
        } else {
            None
        };
        let Some(decoded) = decode_brr(&brr, loop_offset) else {
            continue;
        };
        if decoded.pcm.len() < 128 || decoded.pcm.iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0) < 500 {
            continue;
        }
        samples.push(ExtractedSample {
            srcn,
            start,
            decoded,
            loops,
        });
    }
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_rom_magic_and_truncated_files() {
        assert!(parse_spc(b"not an spc").is_err());
        assert!(parse_spc(&[0; 16]).is_err());
    }

    #[test]
    fn extracts_dkc_theme_samples_when_the_dump_is_present() {
        let path = "/media/ari/HD/Music/spc-packs/Donkey Kong Country/dkc-01.spc";
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let dump = parse_spc(&bytes).expect("dkc dump");
        let samples = extract_samples(&dump);
        assert!(
            (4..=16).contains(&samples.len()),
            "expected a small DKC sample set, got {}",
            samples.len()
        );
        assert!(samples.iter().any(|sample| sample.loops && sample.decoded.loop_start.is_some()));
        assert!(samples.iter().all(|sample| sample.decoded.pcm.len() >= 128));
    }
}

pub const IPL_ROM: [u8; 64] = [
    0xcd, 0xef, 0xbd, 0xe8, 0x00, 0xc6, 0x1d, 0xd0, 0xfc, 0x8f, 0xaa, 0xf4, 0x8f, 0xbb, 0xf5, 0x78,
    0xcc, 0xf4, 0xd0, 0xfb, 0x2f, 0x19, 0xeb, 0xf4, 0xd0, 0xfc, 0x7e, 0xf4, 0xd0, 0x0b, 0xe4, 0xf5,
    0xcb, 0xf4, 0xd7, 0x00, 0xfc, 0xd0, 0xf3, 0xab, 0xf1, 0x10, 0xef, 0x7e, 0xf4, 0x10, 0xeb, 0xba,
    0xf6, 0xda, 0x00, 0xba, 0xf4, 0xc4, 0xf4, 0xdd, 0x5d, 0xd0, 0xdb, 0x1f, 0x00, 0x00, 0xc0, 0xff,
];
