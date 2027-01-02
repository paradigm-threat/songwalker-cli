//! SongWalker CLI — Compile, render, and tune .sw files and presets.
//!
//! Usage:
//!   songwalker_cli <input.sw> [output.wav]
//!   songwalker_cli --check <input.sw>
//!   songwalker_cli --ast <input.sw>
//!   songwalker_cli detect-pitch <preset.json|directory> [--recursive]
//!   songwalker_cli tune <preset.json|directory> [--apply] [--recursive] [--threshold <cents>]

mod archive_audio;
mod chip_score;
mod live;
mod midi_file;
mod qa;
mod song_archive;
mod spc;
mod wave;

use songwalker_core::{compiler, dsp, package::SongPackage, parse};
use std::env;
use std::fs;

use std::process;

mod tuner_cli;

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() < 2 {
        print_usage(&args[0]);
        process::exit(1);
    }

    match args[1].as_str() {
        "analyze-audio" | "wave-to-project" => {
            if let Err(error) = wave::command(&args[1..]) {
                eprintln!("{}", serde_json::json!({"kind": "error", "message": error.to_string()}));
                process::exit(1);
            }
        }
        "metadata" => {
            let [_, _, path] = args.as_slice() else {
                eprintln!("Usage: songwalker-cli metadata <song.sw|song.swa>");
                process::exit(1);
            };
            let result = std::fs::File::open(path).map_err(|error| error.to_string())
                .and_then(songwalker_core::metadata::inspect_file)
                .and_then(|metadata| serde_json::to_string_pretty(&metadata).map_err(|error| error.to_string()));
            match result {
                Ok(json) => println!("{json}"),
                Err(error) => {
                    eprintln!("metadata: {error}");
                    process::exit(1);
                }
            }
        }
        "format" => {
            if let Err(error) = song_archive::format_command(&args[2..]) {
                eprintln!("format: {error}");
                process::exit(1);
            }
        }
        "import-midi" | "export-midi" => {
            if let Err(error) = midi_file::command(&args[1..]) {
                eprintln!("{}: {error}", args[1]);
                process::exit(1);
            }
        }
        "qa" => {
            if let Err(error) = qa::command(&args[2..]) {
                eprintln!("qa: {error}");
                process::exit(1);
            }
        }
        "--check" => {
            if args.len() < 3 {
                eprintln!("Error: --check requires a file argument");
                process::exit(1);
            }
            cmd_check(&args[2]);
        }
        "--ast" => {
            if args.len() < 3 {
                eprintln!("Error: --ast requires a file argument");
                process::exit(1);
            }
            cmd_ast(&args[2]);
        }
        "pack" | "pack-archive" | "render-package" | "migrate-rests" => {
            if args.len() != 4 {
                print_usage(&args[0]);
                process::exit(1);
            }
            let result = match args[1].as_str() {
                "pack" => pack(&args[2], &args[3]),
                "migrate-rests" => song_archive::migrate_rests(&args[2], &args[3]),
                "pack-archive" => song_archive::pack(&args[2], &args[3]),
                _ => render_package(&args[2], &args[3]),
            };
            if let Err(error) = result {
                eprintln!("{}: {error}", args[1]);
                process::exit(1);
            }
        }
        "describe" | "stream-pcm" | "serve" => {
            if let Err(error) = live::command(&args[1..]) {
                eprintln!("{}: {error}", args[1]);
                process::exit(1);
            }
        }
        "convert-spc" | "convert-chip" => {
            if args.len() < 4 {
                eprintln!("Usage: {} convert-chip <input> <output.swa|directory> [--seconds N] [--song N] [--all]", args[0]);
                process::exit(1);
            }
            let seconds = args.windows(2).find(|pair| pair[0] == "--seconds").and_then(|pair| pair[1].parse().ok());
            let song = args.windows(2).find(|pair| pair[0] == "--song").and_then(|pair| pair[1].parse::<usize>().ok()).map(|value| value.saturating_sub(1));
            let all = args.iter().any(|arg| arg == "--all");
            let input = std::path::Path::new(&args[2]);
            let output = std::path::Path::new(&args[3]);
            let result = if all {
                chip_score::convert_all(input, seconds)
            } else {
                chip_score::convert_file(input, song, seconds).map(|song| vec![song])
            };
            match result {
                Ok(converted) => {
                    if let Err(error) = chip_score::write_outputs(&converted, output, all) {
                        eprintln!("{}: {error}", args[1]);
                        process::exit(1);
                    }
                    let reports: Vec<_> = converted.iter().map(|song| &song.report).collect();
                    println!("{}", serde_json::to_string_pretty(&reports).unwrap_or_default());
                }
                Err(error) => {
                    eprintln!("{}: {error}", args[1]);
                    process::exit(1);
                }
            }
        }
        "list-chip" => {
            if args.len() < 3 {
                eprintln!("Usage: {} list-chip <input>", args[0]);
                process::exit(1);
            }
            match chip_score::list_songs(std::path::Path::new(&args[2])) {
                Ok(songs) => {
                    for (index, song) in songs.iter().enumerate() {
                        println!("{} {song}", index + 1);
                    }
                }
                Err(error) => {
                    eprintln!("list-chip: {error}");
                    process::exit(1);
                }
            }
        }
        "spc-serve" => {
            let addr = args.get(2).map(String::as_str).unwrap_or("127.0.0.1:48721");
            if let Err(error) = spc::api::serve(addr) {
                eprintln!("spc-serve: {error}");
                process::exit(1);
            }
        }
        "detect-pitch" => {
            tuner_cli::cmd_detect_pitch(&args[2..]);
        }
        "tune" => {
            tuner_cli::cmd_tune(&args[2..]);
        }
        "--help" | "-h" | "help" => {
            print_usage(&args[0]);
        }
        _ => {
            let input = &args[1];
            let output = if args.len() >= 3 {
                args[2].clone()
            } else {
                // Replace .sw extension with .wav, or append .wav
                if input.ends_with(".sw") {
                    format!("{}.wav", &input[..input.len() - 3])
                } else {
                    format!("{input}.wav")
                }
            };
            cmd_render(input, &output);
        }
    }
}

fn print_usage(program: &str) {
    eprintln!("  {program} metadata <song.sw|song.swa>");
    eprintln!("  songwalker_cli qa <scan|apply|restore|loudness|score> ...");
    eprintln!("SongWalker CLI v{}", env!("CARGO_PKG_VERSION"));
    eprintln!();
    eprintln!("Usage:");
    eprintln!("  {program} <input.sw> [output.wav]           Render to WAV");
    eprintln!("  {program} --check <input.sw>                Check syntax only");
    eprintln!("  {program} --ast <input.sw>                  Print AST");
    eprintln!("  {program} pack <input.sw> <score.json>       Package a finite score");
    eprintln!("  {program} import-midi <input.mid> <output.sw>");
    eprintln!("  {program} export-midi <input.sw|input.swa> <output.mid>");
    eprintln!("  {program} pack-archive <archive-project.json> <song.swa>");
    eprintln!("  {program} render-package <score.json> <output.wav>");
    eprintln!("  {program} migrate-rests <input.sw|input.swa> <new-output>");
    eprintln!("  {program} format [--style inline|expanded] [--check|--write|--signature] <file.sw|file.swa> ...");
    eprintln!("  {program} analyze-audio <input.wav|input.mp3|input.flac>");
    eprintln!("  {program} wave-to-project <audio> <output.sw|output.swa> [--bpm N] [--meter N] [--downbeat SECONDS] [--quantize STEPS_PER_BEAT] [--omit-pitched] [--omit-percussion]");
    eprintln!("  {program} describe <score.json|song.sw|song.swa>");
    eprintln!("  {program} stream-pcm <score.json|song.sw|song.swa> [frame] [count]");
    eprintln!("  {program} serve <score.json|song.sw|song.swa> [127.0.0.1:48719 [chord-track [held-track]]]");
    eprintln!("  {program} convert-chip <input> <output.swa|directory> [--seconds N] [--song N] [--all]");
    eprintln!("  {program} convert-spc <input.spc|pack> <output.swa> [--seconds N] [--song N] [--all]");
    eprintln!("  {program} list-chip <input>");
    eprintln!("  {program} spc-serve [127.0.0.1:48721]");

    eprintln!();
    eprintln!("Preset tuning:");
    eprintln!("  {program} detect-pitch <path> [--recursive]");
    eprintln!("      Detect pitch of each zone in preset(s).");
    eprintln!("      <path> can be a preset.json or a directory.");
    eprintln!();
    eprintln!("  {program} tune <path> [options]");
    eprintln!("      Analyse and optionally fix tuning of preset(s).");
    eprintln!("      --apply            Write corrected pitch to preset files");
    eprintln!("      --recursive        Walk directories recursively");
    eprintln!("      --threshold <N>    Adjustment threshold in cents (default: 10)");
}

fn read_source(path: &str) -> String {
    let source = if path.to_ascii_lowercase().ends_with(".swa") {
        song_archive::read(path).and_then(|archive| Ok(archive.playback_source(None)?))
    } else {
        fs::read_to_string(path).map_err(Into::into)
    };
    match source {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error reading '{path}': {e}");
            process::exit(1);
        }
    }
}

fn cmd_check(path: &str) {
    let source = read_source(path);

    match parse(&source) {
        Ok(program) => {
            match compiler::compile(&program) {
                Ok(event_list) => {
                    println!(
                        "✓ {path}: {} events, {:.1} beats",
                        event_list.events.len(),
                        event_list.total_beats,
                    );
                }
                Err(e) => {
                    eprintln!("Compile error in '{path}': {e}");
                    process::exit(1);
                }
            }
        }
        Err(e) => {
            eprintln!("Parse error in '{path}': {e}");
            process::exit(1);
        }
    }
}

fn cmd_ast(path: &str) {
    let source = read_source(path);

    match parse(&source) {
        Ok(program) => {
            println!("{program:#?}");
        }
        Err(e) => {
            eprintln!("Parse error in '{path}': {e}");
            process::exit(1);
        }
    }
}

fn cmd_render(input: &str, output: &str) {
    let result = live::load_audio(input, 44_100)
        .and_then(|(package, engine)| render_score_with_engine(package, engine, output));
    if let Err(error) = result {
        eprintln!("Render: {error}");
        process::exit(1);
    }
}

fn pack(input: &str, output: &str) -> Result<(), Box<dyn std::error::Error>> {
    let package = SongPackage::compile(&read_source(input))?;
    fs::write(output, package.to_bytes()?)?;
    Ok(())
}

fn render_package(input: &str, output: &str) -> Result<(), Box<dyn std::error::Error>> {
    let package = SongPackage::read(fs::File::open(input)?)?;
    render_score(package, output)
}

fn render_score(package: SongPackage, output: &str) -> Result<(), Box<dyn std::error::Error>> {
    if !package.required_presets().is_empty() {
        return Err("This CLI render path needs a self-contained oscillator score".into());
    }

    render_score_with_engine(package, dsp::engine::AudioEngine::new(44_100.0), output)
}

fn render_score_with_engine(
    package: SongPackage, engine: dsp::engine::AudioEngine, output: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = engine.render_cursor(package.score());
    let mut writer = hound::WavWriter::create(output, spec)?;
    let mut left = [0.0; 2_048];
    let mut right = [0.0; 2_048];
    while cursor.remaining() != 0 {
        let count = cursor.render_stereo_into(&mut left, &mut right);
        for index in 0..count {
            writer.write_sample((left[index] * 32767.0).round().clamp(-32768.0, 32767.0) as i16)?;
            writer.write_sample((right[index] * 32767.0).round().clamp(-32768.0, 32767.0) as i16)?;
        }
    }
    writer.finalize()?;
    Ok(())
}
