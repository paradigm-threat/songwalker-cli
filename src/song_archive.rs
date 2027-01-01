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

#[derive(Clone, Copy)]
enum FormatMode {
    Preview,
    Check,
    Write,
    Signature,
}

pub fn format_command(args: &[String]) -> Result<(), Box<dyn Error>> {
    use songwalker_core::formatter::Style;

    let mut style = Style::default();
    let mut mode = None;
    let mut paths = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--style" {
            style = args.next().ok_or("Choose inline or expanded after --style")?.parse()?;
            continue;
        }
        let selected = match arg.as_str() {
            "--check" => FormatMode::Check,
            "--write" => FormatMode::Write,
            "--signature" => FormatMode::Signature,
            flag if flag.starts_with('-') => return Err(format!("Unknown option {flag}").into()),
            _ => {
                paths.push(arg);
                continue;
            }
        };
        if mode.replace(selected).is_some() {
            return Err("Choose only one of --check, --write, and --signature".into());
        }
    }
    let mode = mode.unwrap_or(FormatMode::Preview);
    if paths.is_empty() || (matches!(mode, FormatMode::Preview | FormatMode::Signature) && paths.len() != 1) {
        return Err("Supply one file for preview or signature, or use --check or --write for multiple files".into());
    }
    let mut failures = 0;
    for path in paths {
        if let Err(error) = format_file(Path::new(path), style, mode) {
            eprintln!("{path}: {error}");
            failures += 1;
        }
    }
    if failures == 0 { Ok(()) } else { Err(format!("{failures} file(s) failed").into()) }
}

fn format_file(path: &Path, style: songwalker_core::formatter::Style, mode: FormatMode) -> Result<(), Box<dyn Error>> {
    use songwalker_core::formatter;

    let archive = match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("swa") => true,
        Some(ext) if ext.eq_ignore_ascii_case("sw") => false,
        _ => return Err("Expected a .sw source or .swa project".into()),
    };
    let limit = if archive { PUBLISH_LIMIT - 1 } else { 256 * 1024 };
    let original = bounded_read(path, limit)?;
    let output = if archive {
        let project = Archive::open(original.clone())?;
        if matches!(mode, FormatMode::Signature) {
            println!("{}", formatter::playback_signature(&project.playback_source(None)?)?);
            return Ok(());
        }
        project.format_sources(style)?
    } else {
        let source = std::str::from_utf8(&original)?;
        if matches!(mode, FormatMode::Signature) {
            println!("{}", formatter::playback_signature(source)?);
            return Ok(());
        }
        formatter::format(source, style)?.into_bytes()
    };
    match mode {
        FormatMode::Preview => {
            if archive {
                print!("{}", Archive::open(output)?.playback_source(None)?);
            } else {
                std::io::stdout().lock().write_all(&output)?;
            }
        }
        FormatMode::Check if output != original => return Err("Formatting differs".into()),
        FormatMode::Write if output != original => {
            let metadata = fs::symlink_metadata(path)?;
            if !metadata.is_file() {
                return Err("Choose a regular file to update".into());
            }
            let directory = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let mut temp = tempfile::NamedTempFile::new_in(directory)?;
            temp.write_all(&output)?;
            temp.as_file().set_permissions(metadata.permissions())?;
            if bounded_read(path, limit)? != original {
                return Err("The file changed during formatting".into());
            }
            temp.persist(path)?;
        }
        _ => {}
    }
    Ok(())
}
