use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

use songwalker_core::midi;

pub fn command(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [command, input, output] = args else {
        return Err("Specify an input file and a new output path".into());
    };
    let destination = Path::new(output);
    let ext = destination
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (bytes, warnings) = if command == "import-midi" {
        if ext != "sw" {
            return Err("MIDI import writes an editable .sw file".into());
        }
        let mut bytes = Vec::new();
        File::open(input)?
            .take(midi::MAX_MIDI_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        let result = midi::import(&bytes)?;
        (result.source.into_bytes(), result.warnings)
    } else {
        if !matches!(ext.as_str(), "mid" | "midi") {
            return Err("MIDI export writes a .mid or .midi file".into());
        }
        let result = midi::export(&super::read_source(input))?;
        (result.bytes, result.warnings)
    };
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(&bytes)?;
    staged.as_file().sync_all()?;
    staged.persist_noclobber(destination)?;
    for warning in warnings {
        eprintln!("{warning}");
    }
    println!("Saved {}", destination.display());
    Ok(())
}
