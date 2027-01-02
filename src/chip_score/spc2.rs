//! SPC2 (`.sp2`) reader. Rebuilds one normal SPC snapshot per song.

const HEADER: usize = 16;
const SONG_BLOCK: usize = 1024;
const RAM_BLOCK: usize = 256;
const SPC_MAGIC: &[u8] = b"SNES-SPC700 Sound File Data v0.30\x1A\x1A";

pub struct Spc2Song {
    pub name: String,
    pub bytes: Vec<u8>,
}

pub fn list_songs(bytes: &[u8]) -> Result<Vec<String>, String> {
    Ok(songs(bytes)?.into_iter().map(|song| song.name).collect())
}

pub fn song(bytes: &[u8], index: usize) -> Result<Spc2Song, String> {
    songs(bytes)?
        .into_iter()
        .nth(index)
        .ok_or_else(|| format!("SPC2 set has no song {}", index + 1))
}

pub fn songs(bytes: &[u8]) -> Result<Vec<Spc2Song>, String> {
    if bytes.len() < HEADER || &bytes[..5] != b"KSPC\x1A" {
        return Err("File is not an SPC2 set".into());
    }
    if bytes[5] != 1 {
        return Err(format!("Unsupported SPC2 revision {}.{}", bytes[5], bytes[6]));
    }
    let count = u16::from_le_bytes([bytes[7], bytes[8]]) as usize;
    if count == 0 {
        return Err("SPC2 set contains no songs".into());
    }
    let blocks_at = HEADER + count * SONG_BLOCK;
    if bytes.len() < blocks_at {
        return Err("SPC2 set is truncated".into());
    }
    let mut max_block = 0usize;
    for index in 0..count {
        let block = &bytes[HEADER + index * SONG_BLOCK..HEADER + (index + 1) * SONG_BLOCK];
        for part in 0..256 {
            let offset = part * 2;
            max_block = max_block.max(u16::from_le_bytes([block[offset], block[offset + 1]]) as usize);
        }
    }
    let ram_end = blocks_at + (max_block + 1) * RAM_BLOCK;
    if bytes.len() < ram_end {
        return Err("SPC2 RAM blocks are truncated".into());
    }
    let ram = &bytes[blocks_at..ram_end];
    let mut songs = Vec::with_capacity(count);
    for index in 0..count {
        let block = &bytes[HEADER + index * SONG_BLOCK..HEADER + (index + 1) * SONG_BLOCK];
        songs.push(rebuild(bytes, block, ram, index)?);
    }
    Ok(songs)
}

fn rebuild(file: &[u8], block: &[u8], ram_blocks: &[u8], index: usize) -> Result<Spc2Song, String> {
    let mut spc = vec![0u8; 0x10200];
    spc[..35].copy_from_slice(SPC_MAGIC);
    spc[0x23] = 0x1a;
    spc[0x24] = 30;
    spc[0x25..0x2c].copy_from_slice(&block[704..711]);
    let play_ticks = u32::from_le_bytes(block[716..720].try_into().unwrap());
    let seconds = (play_ticks / 64_000).clamp(0, 999);
    if seconds > 0 {
        let text = format!("{seconds:03}");
        spc[0xa9..0xac].copy_from_slice(text.as_bytes());
    }
    let fade_ticks = u32::from_le_bytes(block[720..724].try_into().unwrap());
    let fade_ms = fade_ticks / 64;
    let fade = format!("{fade_ms:05}");
    spc[0xac..0xb1].copy_from_slice(&fade.as_bytes()[..5]);

    let mut song = text_field(block, 768, 32);
    let mut game = text_field(block, 800, 32);
    let extended = u32::from_le_bytes(block[1020..1024].try_into().unwrap()) as usize;
    if extended > 0 {
        apply_extended(file, extended, &mut song, &mut game);
    }
    write_text(&mut spc[0x2e..0x4e], &song);
    write_text(&mut spc[0x4e..0x6e], &game);

    for part in 0..256 {
        let offset = part * 2;
        let block_index = u16::from_le_bytes([block[offset], block[offset + 1]]) as usize;
        let start = block_index * RAM_BLOCK;
        let end = start + RAM_BLOCK;
        if end > ram_blocks.len() {
            return Err(format!("SPC2 song {} points at a missing RAM block", index + 1));
        }
        spc[0x100 + part * RAM_BLOCK..0x100 + (part + 1) * RAM_BLOCK]
            .copy_from_slice(&ram_blocks[start..end]);
    }
    spc[0x10100..0x10180].copy_from_slice(&block[512..640]);
    spc[0x101c0..0x10200].copy_from_slice(&block[640..704]);

    let file = text_field(block, 992, 28);
    let name = if !file.is_empty() {
        file
    } else if !song.is_empty() {
        song
    } else {
        format!("song-{:02}", index + 1)
    };
    Ok(Spc2Song { name, bytes: spc })
}

fn apply_extended(file: &[u8], pointer: usize, song: &mut String, game: &mut String) {
    let mut cursor = pointer;
    while cursor + 2 <= file.len() {
        let kind = file[cursor];
        let len = file[cursor + 1] as usize;
        cursor += 2;
        if kind == 0 || cursor + len > file.len() {
            break;
        }
        let text = String::from_utf8_lossy(&file[cursor..cursor + len]);
        match kind {
            1 => song.push_str(&text),
            2 => game.push_str(&text),
            _ => {}
        }
        cursor += len;
    }
}

fn text_field(block: &[u8], start: usize, len: usize) -> String {
    let raw = &block[start..start + len];
    let end = raw.iter().position(|byte| *byte == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim().to_string()
}

fn write_text(dest: &mut [u8], text: &str) {
    let bytes = text.as_bytes();
    let count = bytes.len().min(dest.len());
    dest[..count].copy_from_slice(&bytes[..count]);
}

/// Pack one or more SPC snapshots into an SPC2 set. Used by tests and song sets.
pub fn pack(spcs: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    if spcs.is_empty() {
        return Err("No SPC snapshots to pack".into());
    }
    let mut blocks = Vec::new();
    let mut maps = Vec::new();
    for spc in spcs {
        if spc.len() < 0x10180 || !spc.starts_with(b"SNES-SPC700") {
            return Err("SPC2 pack needs complete SPC snapshots".into());
        }
        let mut map = Vec::with_capacity(512);
        for part in 0..256 {
            let ram = &spc[0x100 + part * 256..0x100 + (part + 1) * 256];
            let index = if let Some(found) = blocks.iter().position(|block| block == ram) {
                found
            } else {
                blocks.push(ram.to_vec());
                blocks.len() - 1
            };
            if index > u16::MAX as usize {
                return Err("SPC2 set has too many RAM blocks".into());
            }
            map.extend_from_slice(&(index as u16).to_le_bytes());
        }
        maps.push(map);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"KSPC\x1A");
    out.push(1);
    out.push(0);
    out.extend_from_slice(&(spcs.len() as u16).to_le_bytes());
    out.extend_from_slice(&[0; 7]);
    for (spc, map) in spcs.iter().zip(maps) {
        let mut block = vec![0u8; SONG_BLOCK];
        block[..512].copy_from_slice(&map);
        block[512..640].copy_from_slice(&spc[0x10100..0x10180]);
        if spc.len() >= 0x10200 {
            block[640..704].copy_from_slice(&spc[0x101c0..0x10200]);
        }
        block[704..711].copy_from_slice(&spc[0x25..0x2c]);
        let seconds = if spc.len() > 0xac && spc[0x23] == 0x1a {
            std::str::from_utf8(&spc[0xa9..0xac])
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
                .unwrap_or(0)
        } else {
            0
        };
        block[716..720].copy_from_slice(&(seconds * 64_000).to_le_bytes());
        block[768..800].copy_from_slice(&spc[0x2e..0x4e]);
        block[800..832].copy_from_slice(&spc[0x4e..0x6e]);
        out.extend_from_slice(&block);
    }
    for block in blocks {
        out.extend_from_slice(&block);
    }
    Ok(out)
}
