use serde::Deserialize;
use songwalker_core::archive::{Archive, Builder, PUBLISH_LIMIT};
use std::error::Error;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

const MAX_ASSET: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    entry: String,
    #[serde(default)]
    source_files: Vec<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    path: String,
    reference: String,
    link: Option<String>,
}

fn bounded_read(path: &Path, limit: usize) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut output = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut output)?;
    if output.len() > limit {
        return Err(format!("{} exceeds its byte limit", path.display()).into());
    }
    Ok(output)
}

pub fn pack(project: &str, output: &str) -> Result<(), Box<dyn Error>> {
    let project_path = Path::new(project).canonicalize()?;
    let root = project_path
        .parent()
        .ok_or("Archive project has no root directory")?;
    let project: Project = serde_json::from_slice(&bounded_read(&project_path, 256 * 1024)?)?;
    let read_relative = |path: &str| -> Result<Vec<u8>, Box<dyn Error>> {
        let canonical = root.join(path).canonicalize()?;
        if !canonical.starts_with(root) || !canonical.is_file() {
            return Err(format!("Archive project file '{path}' is outside the project").into());
        }
        bounded_read(&canonical, MAX_ASSET)
    };

    let mut builder = Builder::new(project.entry.clone());
    builder.append(
        project.entry.clone(),
        &read_relative(&project.entry)?,
        None,
        None,
    )?;
    for path in project.source_files {
        builder.append(path.clone(), &read_relative(&path)?, None, None)?;
    }
    for asset in project.assets {
        builder.append(
            asset.path.clone(),
            &read_relative(&asset.path)?,
            Some(asset.reference),
            asset.link,
        )?;
    }
    let bytes = builder.finish()?;
    fs::write(output, &bytes)?;
    println!("Wrote {output} ({} bytes)", bytes.len());
    Ok(())
}

pub fn read(path: &str) -> Result<Archive, Box<dyn Error>> {
    Ok(Archive::open(bounded_read(
        Path::new(path),
        PUBLISH_LIMIT - 1,
    )?)?)
}

pub fn migrate_rests(input: &str, output: &str) -> Result<(), Box<dyn Error>> {
    let suffix = |path: &str| {
        Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
    };
    let extension = suffix(input);
    if extension != suffix(output) {
        return Err("Use the same .sw or .swa extension for the converted copy".into());
    }
    let bytes = match extension.as_deref() {
        Some("sw") => {
            let source = String::from_utf8(bounded_read(Path::new(input), 256 * 1024)?)?;
            songwalker_core::parse(&source)?;
            source.into_bytes()
        }
        Some("swa") => {
            let archive = Archive::open(bounded_read(Path::new(input), PUBLISH_LIMIT - 1)?)?;
            let source = archive.playback_source(None)?;
            songwalker_core::parse(&source)?;
            bounded_read(Path::new(input), PUBLISH_LIMIT - 1)?
        }
        _ => return Err("Select a .sw or .swa file to convert".into()),
    };
    let mut file = File::options().create_new(true).write(true).open(output)?;
    if let Err(error) = file.write_all(&bytes) {
        drop(file);
        let _ = fs::remove_file(output);
        return Err(error.into());
    }
    println!("Wrote migrated copy to {output}");
    Ok(())
}
