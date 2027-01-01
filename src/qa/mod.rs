mod audio;
mod tags;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use songwalker_core::{
    compiler, parse,
    qa::{self, Report},
};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Seek, Write},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
};
use walkdir::WalkDir;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Entry {
    version: u32,
    pub path: String,
    pub id: Option<String>,
    pub payload: Option<String>,
    pub file_sha256: Option<String>,
    pub analysis: Option<Report>,
    error: Option<String>,
}

impl Entry {
    fn failure(path: String, error: impl ToString) -> Self {
        Self {
            version: qa::VERSION,
            path,
            id: None,
            payload: None,
            file_sha256: None,
            analysis: None,
            error: Some(error.to_string()),
        }
    }
}

pub fn command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("scan") => {
            let opts = options(&args[1..], &["--root", "--report", "--csv", "--jobs"])?;
            let root = root(&opts)?;
            let report = required(&opts, "--report")?;
            let csv = required(&opts, "--csv")?;
            let jobs = opts.get("--jobs").map(|s| s.parse()).transpose()?.unwrap_or(2_usize);
            if !(1..=16).contains(&jobs) {
                return Err("--jobs must be 1–16".into());
            }
            scan(&root, Path::new(report), Path::new(csv), jobs)
        }
        Some("apply") => {
            let opts = options(&args[1..], &["--root", "--report", "--approve", "--journal"])?;
            let root = root(&opts)?;
            let report = read_report(Path::new(required(&opts, "--report")?))?;
            let approval = fs::read_to_string(required(&opts, "--approve")?)?;
            let ids: HashSet<_> = approval.lines().map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#')).collect();
            if ids.is_empty() {
                return Err("The approval file requires at least one review ID".into());
            }
            let entries: Vec<_> = report.values().filter(|entry| entry.version == qa::VERSION
                && entry.id.as_deref().is_some_and(|id| ids.contains(id))).collect();
            if entries.len() != ids.len() {
                return Err("Each reviewed ID must match one current report entry".into());
            }
            tags::apply(&root, &entries, Path::new(required(&opts, "--journal")?))
        }
        Some("restore") => {
            let opts = options(&args[1..], &["--root", "--journal", "--id"])?;
            tags::restore(&root(&opts)?, Path::new(required(&opts, "--journal")?), required(&opts, "--id")?)
        }
        Some("loudness") => {
            let [_, input] = args else { return Err("Use qa loudness INPUT_AUDIO".into()); };
            let (_, report) = audio::Input::open(Path::new(input))?.analyze(true)?;
            let report = report.ok_or("No loudness report is available")?;
            let gain = report.integrated_lufs.zip(report.true_peak_dbtp).map(|(lufs, peak)| {
                // Match Studio's -16 LUFS target and its limiter margin.
                (24.0_f64.min(-16.0 - lufs).min(-0.2 - peak) * 100.0).floor() / 100.0
            });
            println!("{}", serde_json::to_string(&serde_json::json!({
                "analysis": report,
                "suggested_master_gain_db": gain,
                "peak_ceiling_dbtp": -1.0,
            }))?);
            Ok(())
        }
        Some("score") => {
            let source = args.get(1).ok_or("qa score requires a .sw source file")?;
            let opts = options(&args[2..], &["--rules", "--wav"])?;
            let program = parse(&fs::read_to_string(source)?)?;
            let score = compiler::compile_strict(&program)?;
            let rules = match opts.get("--rules") {
                Some(rules) => serde_json::from_reader(File::open(rules)?)?,
                None => Vec::new(),
            };
            let notes = qa::analyze_score(&score, &rules)?;
            let audio = opts.get("--wav")
                .map(|wav| qa::analyze_wav(File::open(wav).map_err(|e| e.to_string())?, Some(&score), None))
                .transpose()?;
            println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "score": notes, "audio": audio }))?);
            Ok(())
        }
        _ => Err("Use qa scan --root DIR --report PATH.jsonl --csv PATH.csv [--jobs N], qa apply --root DIR --report PATH.jsonl --approve IDS.txt --journal DIR, qa restore --root DIR --journal DIR --id ID, qa loudness INPUT_AUDIO, or qa score INPUT.sw [--rules RULES.json] [--wav MIX.wav]".into()),
    }
}

fn options<'a>(args: &'a [String], accepted: &[&str]) -> Result<BTreeMap<&'a str, &'a str>> {
    let mut opts = BTreeMap::new();
    for part in args.chunks(2) {
        let key = part[0].as_str();
        if !accepted.contains(&key) || part.len() != 2 || part[1].starts_with("--") {
            return Err(format!("Unexpected option or missing value: {key}").into());
        }
        if opts.insert(key, part[1].as_str()).is_some() {
            return Err(format!("Duplicate option: {key}").into());
        }
    }
    Ok(opts)
}

fn required<'a>(opts: &BTreeMap<&str, &'a str>, key: &str) -> Result<&'a str> {
    opts.get(key)
        .copied()
        .ok_or_else(|| format!("Missing {key}").into())
}

fn root(opts: &BTreeMap<&str, &str>) -> Result<PathBuf> {
    let root = fs::canonicalize(required(opts, "--root")?)?;
    if !root.is_dir() {
        return Err("--root must be an existing directory".into());
    }
    Ok(root)
}

fn read_report(path: &Path) -> Result<BTreeMap<String, Entry>> {
    parse_report(BufReader::new(File::open(path)?))
}

fn parse_report(reader: impl BufRead) -> Result<BTreeMap<String, Entry>> {
    let mut entries = BTreeMap::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line?;
        let entry: Entry = serde_json::from_str(&line)
            .map_err(|e| format!("Invalid report row {}: {e}", index + 1))?;
        entries.insert(entry.path.clone(), entry);
    }
    Ok(entries)
}

fn supports(path: &Path) -> bool {
    path.extension()
        .and_then(|v| v.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "mp3" | "flac" | "wav" | "m4a" | "aac" | "ogg" | "oga"
            )
        })
}

fn scan(root: &Path, report_path: &Path, csv_path: &Path, jobs: usize) -> Result<()> {
    if report_path.extension().and_then(|ext| ext.to_str()) != Some("jsonl")
        || csv_path.extension().and_then(|ext| ext.to_str()) != Some("csv")
    {
        return Err("Report and summary outputs require .jsonl and .csv extensions".into());
    }
    let mut output = writable_report(report_path)?;
    // Discard only an unterminated final record after an interrupted append.
    let mut bytes = BufReader::new(&output);
    let mut row = Vec::new();
    let mut boundary = 0_u64;
    loop {
        row.clear();
        let len = bytes.read_until(b'\n', &mut row)?;
        if len == 0 || row.last() != Some(&b'\n') {
            break;
        }
        boundary += len as u64;
    }
    output.set_len(boundary)?;
    output.rewind()?;
    let previous = parse_report(BufReader::new(&output))?;
    let mut rows = BTreeMap::new();
    let mut paths = Vec::new();
    for item in WalkDir::new(root).follow_links(false) {
        match item {
            Ok(item) if item.file_type().is_file() && supports(item.path()) => {
                let relative = item.path().strip_prefix(root)?;
                if let Some(path) = relative.to_str() {
                    paths.push(path.to_owned());
                } else {
                    let path = relative.to_string_lossy().into_owned();
                    let entry = Entry::failure(path.clone(), "File name is not valid UTF-8");
                    append(&mut output, &entry)?;
                    rows.insert(path, entry);
                }
            }
            Err(error) => {
                let path = error
                    .path()
                    .unwrap_or(root)
                    .strip_prefix(root)?
                    .to_string_lossy()
                    .into_owned();
                let entry = Entry::failure(path.clone(), error);
                append(&mut output, &entry)?;
                rows.insert(path, entry);
            }
            _ => {}
        }
    }
    paths.sort_unstable();
    let next = AtomicUsize::new(0);
    let (send, recv) = mpsc::sync_channel(jobs * 2);
    let mut new_rows = 0;
    std::thread::scope(|scope| -> Result<()> {
        for _ in 0..jobs.min(paths.len()) {
            let send = send.clone();
            let paths = &paths;
            let previous = &previous;
            let next = &next;
            scope.spawn(move || {
                while let Some(path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let prior = previous
                        .get(path)
                        .filter(|entry| entry.version == qa::VERSION);
                    let entry = inspect(root, path, prior)
                        .unwrap_or_else(|e| Entry::failure(path.clone(), e));
                    if send.send(entry).is_err() {
                        return;
                    }
                }
            });
        }
        drop(send);
        let mut write_error = None;
        for entry in recv {
            if !previous.get(&entry.path).is_some_and(|prior| {
                entry.error.is_none()
                    && prior.version == entry.version
                    && prior.file_sha256 == entry.file_sha256
                    && prior.analysis.is_some()
            }) {
                if write_error.is_none() {
                    write_error = append(&mut output, &entry).err();
                }
                new_rows += 1;
            }
            rows.insert(entry.path.clone(), entry);
        }
        if let Some(error) = write_error {
            return Err(error);
        }
        Ok(())
    })?;
    let parent = csv_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    write_csv(staged.as_file_mut(), rows.values())?;
    staged.as_file().sync_all()?;
    staged.persist(csv_path)?;
    let failures = rows.values().filter(|entry| entry.error.is_some()).count();
    println!(
        "{} files, {} changed report rows, {} scan failures",
        rows.len(),
        new_rows,
        failures
    );
    Ok(())
}

fn writable_report(path: &Path) -> Result<File> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err("The report must be a regular file".into());
        }
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    file.try_lock()?;
    Ok(file)
}

fn append(file: &mut File, value: &impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    file.write_all(&line)?;
    file.sync_data()?;
    Ok(())
}

fn inspect(root: &Path, relative: &str, prior: Option<&Entry>) -> Result<Entry> {
    let file = local_file(root, relative)?;
    let raw = fingerprint(&file)?;
    if let Some(prior) = prior
        && prior.file_sha256.as_ref() == Some(&raw)
        && prior.analysis.is_some()
    {
        return Ok(prior.clone());
    }
    let cached = prior.and_then(|entry| entry.payload.as_ref().zip(entry.analysis.as_ref()));
    let (payload, analysis) = if let Some((prior_payload, analysis)) = cached {
        let (payload, _) = audio::Input::open(&file)?.analyze(false)?;
        if &payload == prior_payload {
            (payload, Some(analysis.clone()))
        } else {
            audio::Input::open(&file)?.analyze(true)?
        }
    } else {
        audio::Input::open(&file)?.analyze(true)?
    };
    if fingerprint(&file)? != raw {
        return Err("File changed during the scan".into());
    }
    let id = format!(
        "{:x}",
        Sha256::digest(format!("{}\0{relative}\0{payload}", qa::VERSION))
    );
    Ok(Entry {
        version: qa::VERSION,
        path: relative.into(),
        id: Some(id),
        payload: Some(payload),
        file_sha256: Some(raw),
        analysis,
        error: None,
    })
}

pub(super) fn local_file(root: &Path, relative: &str) -> Result<PathBuf> {
    let path = Path::new(relative);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Report path must be relative to the original root".into());
    }
    let path = root.join(path);
    let canonical = fs::canonicalize(&path)?;
    if !canonical.starts_with(root) || canonical != path || !fs::symlink_metadata(&path)?.is_file()
    {
        return Err("Report path leaves the original root or is no longer a regular file".into());
    }
    Ok(path)
}

pub(super) fn fingerprint(path: &Path) -> Result<String> {
    let mut sha = Sha256::new();
    io::copy(&mut File::open(path)?, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

fn write_csv(
    output: impl Write,
    entries: std::collections::btree_map::Values<'_, String, Entry>,
) -> Result<()> {
    let mut writer = csv::Writer::from_writer(output);
    writer.write_record([
        "path",
        "review_id",
        "status",
        "tag_eligible",
        "flags",
        "duration_seconds",
        "true_peak_dbtp",
        "sample_peak_dbfs",
        "lufs",
        "error",
    ])?;
    for entry in entries {
        let report = entry.analysis.as_ref();
        let tags = report.map(tags::values);
        let value = |value: Option<f64>| value.map(|v| format!("{v:.2}")).unwrap_or_default();
        writer.write_record([
            csv_value(&entry.path),
            entry.id.clone().unwrap_or_default(),
            tags.as_ref().map_or("error", |t| t[1].as_str()).into(),
            if tags.is_some() && tags::is_mp3(Path::new(&entry.path)) {
                "MP3".into()
            } else {
                String::new()
            },
            tags.map(|t| t[2].clone()).unwrap_or_default(),
            value(report.map(|r| r.coverage.analyzed_seconds)),
            value(report.and_then(|r| r.true_peak_dbtp)),
            value(report.and_then(|r| r.sample_peak_dbfs)),
            value(report.and_then(|r| r.integrated_lufs)),
            csv_value(entry.error.as_deref().unwrap_or_default()),
        ])?;
    }
    writer.flush()?;
    Ok(())
}

fn csv_value(value: &str) -> String {
    if value.starts_with(['=', '+', '-', '@', '\t', '\r', '\n']) {
        format!("'{value}")
    } else {
        value.to_owned()
    }
}
