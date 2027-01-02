//! Convert chip dumps into an editable Songwalker archive.

pub mod cpu6502;
pub mod listen;
pub mod nsf;
pub mod spc2;
pub mod vgm;
pub mod write;

use crate::spc::convert::{convert_spc_song, list_spc_songs};
use std::fs;
use std::path::{Path, PathBuf};
use write::ConversionReport;

#[derive(Debug)]
pub struct ConvertedSong {
    pub archive: Vec<u8>,
    pub report: ConversionReport,
    pub file_stem: String,
}

pub fn list_songs(path: &Path) -> Result<Vec<String>, String> {
    let name = file_name(path);
    if name.ends_with(".spc") || name.ends_with(".sp2") || name.ends_with(".rsn") || name.ends_with(".rar") || name.ends_with(".zip") {
        return list_spc_songs(path);
    }
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    list_bytes(&bytes, &name)
}

pub fn convert_file(
    path: &Path,
    song: Option<usize>,
    seconds: Option<f64>,
) -> Result<ConvertedSong, String> {
    let name = file_name(path);
    reject_rom(&name)?;
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    if is_spc_family(&name, &bytes) {
        let index = song.unwrap_or(0);
        let converted = convert_spc_song(path, index, seconds)?;
        return Ok(converted);
    }
    convert_bytes(&bytes, &name, song.unwrap_or(0), seconds)
}

pub fn convert_all(path: &Path, seconds: Option<f64>) -> Result<Vec<ConvertedSong>, String> {
    let songs = list_songs(path)?;
    if songs.is_empty() {
        return Err("No songs found".into());
    }
    let mut converted = Vec::new();
    for index in 0..songs.len() {
        converted.push(convert_file(path, Some(index), seconds)?);
    }
    Ok(converted)
}

pub fn convert_bytes(
    bytes: &[u8],
    name: &str,
    song: usize,
    seconds: Option<f64>,
) -> Result<ConvertedSong, String> {
    reject_rom(name)?;
    if bytes.starts_with(b"SNES-SPC700") || bytes.starts_with(b"KSPC") || name.ends_with(".spc") || name.ends_with(".sp2") {
        return crate::spc::convert::convert_spc_bytes(bytes, name, song, seconds, Vec::new());
    }
    if bytes.starts_with(b"NESM") || bytes.starts_with(b"NSFE") || name.ends_with(".nsf") || name.ends_with(".nsfe") {
        return nsf::convert(bytes, name, song, seconds);
    }
    if bytes.starts_with(b"Vgm ") || name.ends_with(".vgm") || name.ends_with(".vgz") || (bytes.starts_with(&[0x1f, 0x8b]) && name.ends_with(".vgz")) {
        return vgm::convert(bytes, name, song, seconds);
    }
    if supported_listen(bytes, name) {
        return listen::convert(bytes, name, song, seconds);
    }
    if bytes.starts_with(b"PSID") || bytes.starts_with(b"RSID") || name.ends_with(".sid") {
        return Err("SID files are not converted by this Game Music Emu build".into());
    }
    Err("Upload an SPC, SPC2, NSF, NSFe, GBS, VGM, HES, KSS, SAP, AY, or GYM file".into())
}

pub fn list_named(bytes: &[u8], name: &str) -> Result<Vec<String>, String> {
    list_bytes(bytes, &name.to_ascii_lowercase())
}

fn list_bytes(bytes: &[u8], name: &str) -> Result<Vec<String>, String> {
    if bytes.starts_with(b"NESM") || bytes.starts_with(b"NSFE") || name.ends_with(".nsf") || name.ends_with(".nsfe") {
        return nsf::list_songs(bytes);
    }
    if bytes.starts_with(b"KSPC") || name.ends_with(".sp2") {
        return spc2::list_songs(bytes);
    }
    let count = match songwalker_core::chip::track_count(bytes) {
        Ok(count) => count as usize,
        Err(_) if cfg!(target_arch = "wasm32") => 1,
        Err(error) => return Err(error),
    };
    Ok((1..=count.max(1)).map(|index| format!("Song {index}")).collect())
}

fn supported_listen(bytes: &[u8], name: &str) -> bool {
    bytes.starts_with(b"GBS")
        || bytes.starts_with(b"HESM")
        || bytes.starts_with(b"KSCC")
        || bytes.starts_with(b"KSSX")
        || bytes.starts_with(b"SAP\r")
        || bytes.starts_with(b"SAP\n")
        || bytes.starts_with(b"ZXAY")
        || bytes.starts_with(b"GYMX")
        || name.ends_with(".gbs")
        || name.ends_with(".hes")
        || name.ends_with(".kss")
        || name.ends_with(".sap")
        || name.ends_with(".ay")
        || name.ends_with(".gym")
}

fn reject_rom(name: &str) -> Result<(), String> {
    if name.ends_with(".rom")
        || name.ends_with(".sfc")
        || name.ends_with(".smc")
        || name.ends_with(".nes")
        || name.ends_with(".gb")
        || name.ends_with(".gbc")
    {
        return Err("ROM images are not converted; upload a chip music dump".into());
    }
    Ok(())
}

fn is_spc_family(name: &str, bytes: &[u8]) -> bool {
    name.ends_with(".spc")
        || name.ends_with(".sp2")
        || name.ends_with(".rsn")
        || name.ends_with(".rar")
        || name.ends_with(".zip")
        || bytes.starts_with(b"SNES-SPC700")
        || bytes.starts_with(b"KSPC")
        || bytes.starts_with(b"Rar!")
        || bytes.starts_with(b"PK")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn write_outputs(songs: &[ConvertedSong], output: &Path, all: bool) -> Result<(), String> {
    if all || songs.len() > 1 {
        fs::create_dir_all(output).map_err(|error| error.to_string())?;
        for (index, song) in songs.iter().enumerate() {
            let path = output.join(format!("{:02}-{}.swa", index + 1, song.file_stem));
            fs::write(path, &song.archive).map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    let song = songs.first().ok_or("No converted song")?;
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
    }
    fs::write(output, &song.archive).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests;

pub fn safe_stem(name: &str) -> String {
    let stem = PathBuf::from(name)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("song")
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    if stem.is_empty() { "song".into() } else { stem }
}
