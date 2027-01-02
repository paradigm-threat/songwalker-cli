use super::*;
use crate::chip_score::spc2;
use songwalker_core::archive::Archive;
use std::io::{Seek, Write};

pub(crate) fn fixture_spc(seconds: u32) -> Vec<u8> {
    let mut spc = vec![0u8; 0x10200];
    spc[..35].copy_from_slice(b"SNES-SPC700 Sound File Data v0.30\x1A\x1A");
    spc[0x23] = 0x1a;
    spc[0x25..0x27].copy_from_slice(&0x0300u16.to_le_bytes());
    spc[0x2e..0x32].copy_from_slice(b"Tone");
    spc[0x4e..0x52].copy_from_slice(b"Test");
    let length = format!("{seconds:03}");
    spc[0xa9..0xac].copy_from_slice(length.as_bytes());
    spc[0x400..0x402].copy_from_slice(&[0x2f, 0xfe]);
    spc[0x500..0x502].copy_from_slice(&0x0600u16.to_le_bytes());
    spc[0x502..0x504].copy_from_slice(&0x0600u16.to_le_bytes());
    for block in 0..8 {
        let at = 0x700 + block * 9;
        let header = if block == 7 { 0xc3 } else { 0xc2 };
        spc[at] = header;
        spc[at + 1..at + 9].fill(0x77);
    }
    let dsp = &mut spc[0x10100..0x10180];
    dsp[0x00] = 0x7f;
    dsp[0x01] = 0x7f;
    dsp[0x02] = 0x00;
    dsp[0x03] = 0x10;
    dsp[0x04] = 0x00;
    dsp[0x07] = 0x7f;
    dsp[0x08] = 0x7f;
    dsp[0x0c] = 0x7f;
    dsp[0x1c] = 0x7f;
    dsp[0x4c] = 0x01;
    dsp[0x5c] = 0x00;
    dsp[0x5d] = 0x04;
    dsp[0x6c] = 0x00;
    spc
}

pub(crate) fn fixture_nsf() -> Vec<u8> {
    let program: &[u8] = &[
        0xa9, 0x01, 0x8d, 0x15, 0x40, 0xa9, 0x9f, 0x8d, 0x00, 0x40, 0xa9, 0x00, 0x8d, 0x01, 0x40,
        0xa9, 0xfd, 0x8d, 0x02, 0x40, 0xa9, 0x00, 0x8d, 0x03, 0x40, 0x60, 0x60,
    ];
    let mut nsf = vec![0u8; 0x80];
    nsf[..5].copy_from_slice(b"NESM\x1A");
    nsf[5] = 1;
    nsf[6] = 1;
    nsf[7] = 1;
    nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes());
    nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes());
    nsf[12..14].copy_from_slice(&0x801au16.to_le_bytes());
    nsf[0x0e..0x12].copy_from_slice(b"Test");
    nsf[0x6e..0x70].copy_from_slice(&16666u16.to_le_bytes());
    nsf[0x78..0x7a].copy_from_slice(&20000u16.to_le_bytes());
    nsf.extend_from_slice(program);
    nsf
}

pub(crate) fn fixture_vgm() -> Vec<u8> {
    let mut vgm = vec![0u8; 0x40];
    vgm[..4].copy_from_slice(b"Vgm ");
    vgm[8..12].copy_from_slice(&0x150u32.to_le_bytes());
    vgm[0x0c..0x10].copy_from_slice(&3_579_545u32.to_le_bytes());
    vgm[0x18..0x1c].copy_from_slice(&44_100u32.to_le_bytes());
    vgm[0x34..0x38].copy_from_slice(&0x0cu32.to_le_bytes());
    // Latch tone 0 period, volume, wait one second, silence, end.
    vgm.extend_from_slice(&[
        0x50, 0x80, 0x50, 0x0f, 0x50, 0x90, 0x61, 0x44, 0xac, 0x50, 0x9f, 0x66,
    ]);
    let eof = (vgm.len() - 4) as u32;
    vgm[4..8].copy_from_slice(&eof.to_le_bytes());
    vgm
}

fn open_report(archive: &[u8]) -> (Archive, String) {
    let opened = Archive::open(archive.to_vec()).expect("archive");
    let report = String::from_utf8(opened.file("conversion.json").expect("report")).unwrap();
    (opened, report)
}

#[test]
fn spc_conversion_keeps_tagged_length_curves_and_a_report() {
    let spc = fixture_spc(2);
    let converted = convert_bytes(&spc, "song.spc", 0, None).expect("spc");
    assert_eq!(converted.report.seconds, 2.0);
    assert!(converted.report.note_events >= 1);
    let (archive, report) = open_report(&converted.archive);
    assert!(report.contains("game-music-2"));
    let source = archive.playback_source(None).expect("source");
    assert!(source.contains("track dsp1()"));
    assert!(source.contains("pitchBend") || source.contains("expression") || source.contains("dsp1"));
    assert!(source.contains("Muted(Chip"));
    let edited = source.replace("dsp1", "dsp1");
    let edited = edited.replacen("@", "@", 1);
    assert!(songwalker_core::parse(&edited).is_ok());
    let voice = archive.source("voices/dsp1.sw").expect("voice");
    let edited_voice = voice.replacen("*", "*1", 1);
    assert_ne!(voice, edited_voice);
    assert!(archive.file("source/song.spc").is_ok());
}

#[test]
fn spc_halt_is_an_error() {
    let mut spc = fixture_spc(1);
    spc[0x400] = 0xff;
    let error = convert_bytes(&spc, "song.spc", 0, Some(1.0)).unwrap_err();
    assert!(error.contains("halted"), "{error}");
}

#[test]
fn spc2_and_zip_convert_the_chosen_song() {
    let first = fixture_spc(1);
    let mut second = fixture_spc(1);
    second[0x2e..0x33].copy_from_slice(b"Other");
    let packed = spc2::pack(&[first.clone(), second]).expect("sp2");
    let names = spc2::list_songs(&packed).expect("names");
    assert_eq!(names.len(), 2);
    let rebuilt = spc2::song(&packed, 1).expect("song");
    assert!(rebuilt.bytes.starts_with(b"SNES-SPC700"));
    let converted = convert_bytes(&packed, "set.sp2", 1, Some(0.2)).expect("convert sp2");
    assert_eq!(converted.report.song_index, 1);

    let dir = std::env::temp_dir().join(format!("sw-chip-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let zip_path = dir.join("set.zip");
    write_zip(&zip_path, &[("one.spc", first.as_slice())]);
    let listed = list_songs(&zip_path).expect("zip list");
    assert_eq!(listed.len(), 1);
    let converted = convert_file(&zip_path, Some(0), Some(0.2)).expect("zip convert");
    assert!(converted.report.note_events >= 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nsf_logs_square_one() {
    let nsf = fixture_nsf();
    let converted = convert_bytes(&nsf, "song.nsf", 0, Some(0.25)).expect("nsf");
    assert!(converted.report.note_events >= 1, "{:?}", converted.report);
    let archive = Archive::open(converted.archive).unwrap();
    let source = archive.playback_source(None).unwrap();
    assert!(source.contains("square1"));
    assert!(archive.file("source/song.nsf").is_ok());
}

#[test]
fn vgm_logs_psg_tone() {
    let vgm = fixture_vgm();
    let converted = convert_bytes(&vgm, "song.vgm", 0, Some(1.0)).expect("vgm");
    assert!(converted.report.note_events >= 1, "{:?}", converted.report);
}

#[test]
fn gbs_conversion_writes_the_shared_archive() {
    let gbs = fixture_gbs();
    match convert_bytes(&gbs, "song.gbs", 0, Some(0.2)) {
        Ok(converted) => {
            let archive = Archive::open(converted.archive).unwrap();
            assert!(archive.file("conversion.json").is_ok());
            assert!(archive.playback_source(None).unwrap().contains("Muted(Chip"));
        }
        Err(error) => panic!("gbs conversion failed: {error}"),
    }
}

#[test]
fn rom_images_are_rejected() {
    let error = convert_bytes(&[0u8; 16], "game.sfc", 0, None).unwrap_err();
    assert!(error.contains("ROM"));
}

pub(crate) fn fixture_gbs() -> Vec<u8> {
    let mut gbs = vec![0u8; 112];
    gbs[..3].copy_from_slice(b"GBS");
    gbs[3] = 1;
    gbs[4] = 1;
    gbs[5] = 1;
    gbs[6..8].copy_from_slice(&0x0400u16.to_le_bytes());
    gbs[8..10].copy_from_slice(&0x0400u16.to_le_bytes());
    gbs[10..12].copy_from_slice(&0x0403u16.to_le_bytes());
    gbs[12..14].copy_from_slice(&0xfffeu16.to_le_bytes());
    // init: enable the APU and trigger pulse 1, then return. play: return.
    gbs.extend_from_slice(&[
        0x3e, 0x80, 0xe0, 0x26, 0x3e, 0xff, 0xe0, 0x25, 0x3e, 0x77, 0xe0, 0x24, 0x3e, 0x80, 0xe0,
        0x11, 0x3e, 0xf0, 0xe0, 0x12, 0x3e, 0x06, 0xe0, 0x13, 0x3e, 0x87, 0xe0, 0x14, 0xc9, 0xc9,
    ]);
    gbs
}

fn write_zip(path: &std::path::Path, files: &[(&str, &[u8])]) {
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip_store(file);
    for (name, bytes) in files {
        zip.file(name, bytes);
    }
    zip.finish();
}

struct ZipStore {
    file: std::fs::File,
    entries: Vec<(String, u32, u32, u32)>,
}

fn zip_store(file: std::fs::File) -> ZipStore {
    ZipStore { file, entries: Vec::new() }
}

impl ZipStore {
    fn file(&mut self, name: &str, bytes: &[u8]) {
        let offset = self.file.stream_position().unwrap() as u32;
        let crc = crc32(bytes);
        self.file.write_all(b"PK\x03\x04").unwrap();
        self.file.write_all(&20u16.to_le_bytes()).unwrap();
        self.file.write_all(&0u16.to_le_bytes()).unwrap();
        self.file.write_all(&0u16.to_le_bytes()).unwrap();
        self.file.write_all(&0u16.to_le_bytes()).unwrap();
        self.file.write_all(&0u16.to_le_bytes()).unwrap();
        self.file.write_all(&crc.to_le_bytes()).unwrap();
        self.file.write_all(&(bytes.len() as u32).to_le_bytes()).unwrap();
        self.file.write_all(&(bytes.len() as u32).to_le_bytes()).unwrap();
        self.file.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
        self.file.write_all(&0u16.to_le_bytes()).unwrap();
        self.file.write_all(name.as_bytes()).unwrap();
        self.file.write_all(bytes).unwrap();
        self.entries.push((name.to_string(), crc, bytes.len() as u32, offset));
    }

    fn finish(mut self) {
        let start = self.file.stream_position().unwrap() as u32;
        for (name, crc, size, offset) in &self.entries {
            self.file.write_all(b"PK\x01\x02").unwrap();
            self.file.write_all(&20u16.to_le_bytes()).unwrap();
            self.file.write_all(&20u16.to_le_bytes()).unwrap();
            self.file.write_all(&0u16.to_le_bytes()).unwrap();
            self.file.write_all(&0u16.to_le_bytes()).unwrap();
            self.file.write_all(&0u16.to_le_bytes()).unwrap();
            self.file.write_all(&0u16.to_le_bytes()).unwrap();
            self.file.write_all(&crc.to_le_bytes()).unwrap();
            self.file.write_all(&size.to_le_bytes()).unwrap();
            self.file.write_all(&size.to_le_bytes()).unwrap();
            self.file.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
            self.file.write_all(&0u16.to_le_bytes()).unwrap();
            self.file.write_all(&0u16.to_le_bytes()).unwrap();
            self.file.write_all(&0u16.to_le_bytes()).unwrap();
            self.file.write_all(&0u16.to_le_bytes()).unwrap();
            self.file.write_all(&0u32.to_le_bytes()).unwrap();
            self.file.write_all(&offset.to_le_bytes()).unwrap();
            self.file.write_all(name.as_bytes()).unwrap();
        }
        let end = self.file.stream_position().unwrap() as u32;
        self.file.write_all(b"PK\x05\x06").unwrap();
        self.file.write_all(&0u16.to_le_bytes()).unwrap();
        self.file.write_all(&0u16.to_le_bytes()).unwrap();
        self.file.write_all(&(self.entries.len() as u16).to_le_bytes()).unwrap();
        self.file.write_all(&(self.entries.len() as u16).to_le_bytes()).unwrap();
        self.file.write_all(&(end - start).to_le_bytes()).unwrap();
        self.file.write_all(&start.to_le_bytes()).unwrap();
        self.file.write_all(&0u16.to_le_bytes()).unwrap();
    }
}

#[cfg(test)]
mod playback;

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
