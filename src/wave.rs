use serde_json::json;
use sha2::{Digest, Sha256};
use songwalker_core::{
    archive::{Archive, Builder, PUBLISH_LIMIT},
    package::SongPackage,
};
use songwalker_note_engine::wave::{DraftOptions, analyze, draft, reference_plan};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

type Error = Box<dyn std::error::Error>;

pub(super) fn command(args: &[String]) -> Result<(), Error> {
    match args {
        [mode, input] if mode == "analyze-audio" => {
            let report = analyze(Box::new(File::open(input)?), announce)?;
            println!("{}", serde_json::to_string(&report)?);
        }
        [mode, input, output, args @ ..] if mode == "wave-to-project" => {
            write_project(input, Path::new(output), args)?;
        }
        _ => return Err("Use analyze-audio INPUT or wave-to-project INPUT OUTPUT.sw|OUTPUT.swa [--bpm N] [--meter N] [--downbeat SECONDS] [--quantize STEPS_PER_BEAT] [--omit-pitched] [--omit-percussion].".into()),
    }
    Ok(())
}

fn announce(progress: songwalker_note_engine::wave::Progress) -> bool {
    eprintln!(
        "{}",
        json!({"kind": "progress", "stage": progress.stage, "seconds": progress.seconds})
    );
    true
}

fn write_project(input: &str, output: &Path, args: &[String]) -> Result<(), Error> {
    let extension = output
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if !matches!(extension, "sw" | "swa") {
        return Err("Choose a .sw score or a .swa archive.".into());
    }
    if output.exists() {
        return Err("The output file already exists. Choose a new path.".into());
    }

    let mut file = File::open(input)?;
    if extension == "swa" && file.metadata()?.len() >= PUBLISH_LIMIT as u64 {
        return Err("The recording exceeds the 5 MB archive limit. Choose a .sw score and retain the original audio.".into());
    }
    let report = analyze(Box::new(file.try_clone()?), announce)?;
    let mut options = DraftOptions {
        bpm: report
            .grid
            .bpm
            .map(|bpm| (bpm * 100.).round() / 100.)
            .unwrap_or(f64::NAN),
        meter: 4,
        downbeat: report.grid.first_beat.unwrap_or(0.).min(report.duration),
        quantize: 0,
        pitched: true,
        percussion: true,
    };
    let mut arguments = args.iter();
    while let Some(option) = arguments.next() {
        match option.as_str() {
            "--bpm" => options.bpm = arguments.next().ok_or("--bpm needs a value")?.parse()?,
            "--meter" => {
                options.meter = arguments.next().ok_or("--meter needs a value")?.parse()?
            }
            "--downbeat" => {
                options.downbeat = arguments
                    .next()
                    .ok_or("--downbeat needs a value")?
                    .parse()?
            }
            "--quantize" => {
                options.quantize = arguments
                    .next()
                    .ok_or("--quantize needs a value")?
                    .parse()?
            }
            "--omit-pitched" => options.pitched = false,
            "--omit-percussion" => options.percussion = false,
            _ => return Err(format!("Unknown option {option}").into()),
        }
    }
    if options.bpm.is_nan() {
        return Err("Tempo is ambiguous. Supply a reviewed --bpm.".into());
    }

    let beats = report.duration * options.bpm / 60.;
    let chosen = json!({"bpm": options.bpm, "meter": options.meter, "downbeat": options.downbeat,
        "quantize": options.quantize, "pitched": options.pitched, "percussion": options.percussion});
    let source = draft(&report, options)?;
    let bytes = if extension == "swa" {
        file.seek(SeekFrom::Start(0))?;
        let mut recording = Vec::new();
        file.take(PUBLISH_LIMIT as u64)
            .read_to_end(&mut recording)?;
        if recording.len() >= PUBLISH_LIMIT {
            return Err("The archive source exceeds 5 MB.".into());
        }
        let digest = format!("{:x}", Sha256::digest(&recording));
        let plan = reference_plan(&source, &report.codec, &digest, report.source_rate, beats)?;
        let mut archive = Builder::new("song.sw".into());
        archive.append("song.sw".into(), plan.source.as_bytes(), None, None)?;
        for asset in plan.assets {
            archive.append(
                asset.path.into(),
                asset.contents.as_bytes(),
                Some(format!("./{}", asset.path)),
                None,
            )?;
        }
        archive.append(
            plan.audio_path.clone(),
            &recording,
            Some(format!("./{}", plan.audio_path)),
            None,
        )?;
        let bytes = archive.finish()?;
        SongPackage::compile(&Archive::open(bytes.clone())?.playback_source(None)?)?;
        bytes
    } else {
        SongPackage::compile(&source)?;
        source.into_bytes()
    };
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    pending.write_all(&bytes)?;
    pending.persist_noclobber(output)?;
    println!(
        "{}",
        json!({"kind": "project", "path": output, "bytes": bytes.len(), "options": chosen, "analysis": report})
    );
    Ok(())
}
