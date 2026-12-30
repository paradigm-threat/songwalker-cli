use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

use filetime::FileTime;
use lofty::{
    config::{ParseOptions, ParsingMode},
    file::AudioFile,
    id3::v2::Id3v2Tag,
    mpeg::MpegFile,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use songwalker_core::qa::{Kind, Level, Report};

use super::{Entry, Result, audio, fingerprint, local_file};

const FIELDS: [&str; 4] = [
    "CT_QA_VERSION",
    "CT_QA_STATUS",
    "CT_QA_FLAGS",
    "CT_QA_TRUE_PEAK_DBTP",
];

pub(super) fn is_mp3(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("mp3"))
}

pub(super) fn values(report: &Report) -> [String; 4] {
    let mut flags = report
        .findings
        .iter()
        .map(|finding| match finding.kind {
            Kind::TuningMismatch => "tuning_mismatch",
            Kind::HarmonyRule => "harmony_rule",
            Kind::Clipping => "clipping",
            Kind::TruePeakOver => "true_peak_over",
            Kind::AudibleClash => "audible_clash",
            Kind::CloseScorePitches => "close_score_pitches",
            Kind::Dropout => "candidate_dropout",
        })
        .collect::<Vec<_>>();
    flags.sort_unstable();
    flags.dedup();
    let status = if report.findings.iter().any(|f| f.level == Level::Warning) {
        "warning"
    } else if !flags.is_empty() {
        "listen"
    } else if report.coverage.truncated {
        "partial"
    } else {
        "no_flags"
    };
    [
        report.version.to_string(),
        status.into(),
        flags.join(","),
        report
            .true_peak_dbtp
            .map(|v| format!("{v:.2}"))
            .unwrap_or_else(|| "unavailable".into()),
    ]
}

#[derive(Serialize, Deserialize)]
struct Change {
    id: String,
    path: String,
    before: String,
    after: String,
    payload: String,
}

fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn apply(root: &Path, entries: &[&Entry], journal: &Path) -> Result<()> {
    fs::create_dir_all(journal)?;
    let _guard = journal_lock(journal)?;
    let mut skipped = 0;
    for entry in entries {
        match apply_one(root, entry, journal) {
            Ok(status) => println!("{status} {}", entry.path.escape_debug()),
            Err(error) => {
                skipped += 1;
                eprintln!("Review action for {}: {error}", entry.path.escape_debug());
            }
        }
    }
    if skipped > 0 {
        return Err(
            format!("{skipped} reviewed files need attention. See the per-file results.").into(),
        );
    }
    Ok(())
}

fn apply_one(root: &Path, entry: &Entry, journal: &Path) -> Result<&'static str> {
    let id = entry
        .id
        .as_deref()
        .filter(|id| valid_id(id))
        .ok_or("Invalid review ID")?;
    let expected = entry
        .payload
        .as_deref()
        .ok_or("Report has no audio fingerprint")?;
    let before = entry
        .file_sha256
        .as_deref()
        .ok_or("Report has no file fingerprint")?;
    let path = local_file(root, &entry.path)?;
    if !is_mp3(&path) {
        return Err(
            "Embedded QA tags are verified for MP3 only; the scan report retains this result"
                .into(),
        );
    }
    let source = OpenOptions::new().read(true).write(true).open(&path)?;
    source.try_lock()?;
    let old_meta = source.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if old_meta.nlink() != 1 {
            return Err("Refusing to replace a hard-linked file".into());
        }
    }
    let (payload, _) = audio::Input::open(&path)?.analyze(false)?;
    if payload != expected {
        return Err("Audio payload changed after review".into());
    }
    let report = entry.analysis.as_ref().ok_or("Report has no analysis")?;
    let values = values(report);
    let tag = read_tag(&path)?;
    if has_values(&tag, &values) {
        return Ok("Already tagged");
    }
    if fingerprint(&path)? != before {
        return Err("File or metadata changed after review. Scan again before applying.".into());
    }
    let original = Mp3Header::read(&path)?;
    let untouched_tail = after_id3(&path, original.audio_offset)?;
    let parent = path.parent().ok_or("File has no parent directory")?;
    let file = tempfile::NamedTempFile::new_in(parent)?;
    fs::copy(&path, file.path())?;
    original.replace_qa(&path, file.path(), &values)?;
    let checked = read_tag(file.path())?;
    let staged = Mp3Header::read(file.path())?;
    if staged.frames != original.frames
        || after_id3(file.path(), staged.audio_offset)? != untouched_tail
        || audio::Input::open(file.path())?.analyze(false)?.0 != expected
        || !has_values(&checked, &values)
    {
        return Err("Staged write changed original metadata or encoded audio, or QA tags failed verification".into());
    }
    preserve_attrs(&old_meta, &file)?;
    let after = fingerprint(file.path())?;
    let record = journal.join(format!("{id}.json"));
    let backup = journal.join(format!("{id}.mp3"));
    if record.exists() {
        let saved: Change = serde_json::from_reader(File::open(&record)?)?;
        if saved.before != before || saved.after != after || saved.path != entry.path {
            return Err("This review ID already has a different journal entry. Use a new journal directory.".into());
        }
    } else {
        let staged_backup = tempfile::NamedTempFile::new_in(journal)?;
        fs::copy(&path, staged_backup.path())?;
        preserve_attrs(&old_meta, &staged_backup)?;
        if fingerprint(staged_backup.path())? != before {
            return Err("Original changed during backup".into());
        }
        if !backup.exists() {
            staged_backup.persist_noclobber(&backup)?;
        }
        let mut staged_record = tempfile::NamedTempFile::new_in(journal)?;
        serde_json::to_writer_pretty(
            staged_record.as_file_mut(),
            &Change {
                id: id.into(),
                path: entry.path.clone(),
                before: before.into(),
                after,
                payload: payload.clone(),
            },
        )?;
        staged_record.as_file().sync_all()?;
        staged_record.persist_noclobber(&record)?;
    }
    sync_dir(journal)?;
    if fingerprint(&backup)? != before || fingerprint(&path)? != before {
        return Err("Original or rollback backup changed before replacement".into());
    }
    // Close the original handle before replacement on Windows.
    #[cfg(windows)]
    drop(source);
    sync_dir(parent)?;
    file.persist(&path)?;
    sync_dir(parent)
        .map_err(|error| format!("Tags were written. The directory flush failed: {error}"))?;
    Ok("Tagged")
}

pub(super) fn restore(root: &Path, journal: &Path, id: &str) -> Result<()> {
    if !valid_id(id) {
        return Err("Invalid review ID".into());
    }
    let _guard = journal_lock(journal)?;
    let change: Change = serde_json::from_reader(File::open(journal.join(format!("{id}.json")))?)?;
    if change.id != id {
        return Err("Journal record does not match this ID".into());
    }
    let path = local_file(root, &change.path)?;
    let source = OpenOptions::new().read(true).write(true).open(&path)?;
    source.try_lock()?;
    let current = fingerprint(&path)?;
    if current == change.before {
        println!("Already restored {}", change.path.escape_debug());
        return Ok(());
    }
    if current != change.after {
        return Err("File changed since this QA write. The journal backup is available for manual recovery.".into());
    }
    let backup = journal.join(format!("{id}.mp3"));
    let backup_meta = fs::metadata(&backup)?;
    if fingerprint(&backup)? != change.before
        || audio::Input::open(&backup)?.analyze(false)?.0 != change.payload
    {
        return Err("Rollback backup failed verification".into());
    }
    let parent = path.parent().ok_or("File has no parent directory")?;
    let staged = tempfile::NamedTempFile::new_in(parent)?;
    fs::copy(&backup, staged.path())?;
    preserve_attrs(&backup_meta, &staged)?;
    if fingerprint(staged.path())? != change.before || fingerprint(&path)? != change.after {
        return Err("Original or backup changed during restore".into());
    }
    #[cfg(windows)]
    drop(source);
    sync_dir(parent)?;
    staged.persist(&path)?;
    sync_dir(parent)
        .map_err(|error| format!("Original restored. The directory flush failed: {error}"))?;
    println!("Restored {}", change.path.escape_debug());
    Ok(())
}

fn journal_lock(journal: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(journal.join(".qa-lock"))?;
    lock.try_lock()?;
    Ok(lock)
}

fn preserve_attrs(original: &fs::Metadata, staged: &tempfile::NamedTempFile) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = staged.as_file().metadata()?;
        if meta.uid() != original.uid() || meta.gid() != original.gid() {
            return Err("Staged file would change ownership".into());
        }
    }
    staged.as_file().set_permissions(original.permissions())?;
    filetime::set_file_handle_times(
        staged.as_file(),
        Some(FileTime::from_last_access_time(original)),
        Some(FileTime::from_last_modification_time(original)),
    )?;
    staged.as_file().sync_all()?;
    Ok(())
}

fn read_tag(path: &Path) -> Result<Id3v2Tag> {
    let mut file = File::open(path)?;
    let options = ParseOptions::new()
        .parsing_mode(ParsingMode::Strict)
        .read_properties(false);
    let mpeg = MpegFile::read_from(&mut file, options)?;
    Ok(mpeg.id3v2().cloned().unwrap_or_default())
}

fn has_values(tag: &Id3v2Tag, values: &[String; 4]) -> bool {
    let mut copy = tag.clone();
    FIELDS.into_iter().zip(values).all(|(key, value)| {
        if copy.get_user_text(key) != Some(value.as_str()) {
            return false;
        }
        copy.remove_user_text(key);
        copy.get_user_text(key).is_none()
    })
}

/// Preserve complete original frames, including artwork, private tags and
/// chapters. The simple writer is limited to v2.3/2.4 without header flags.
struct Mp3Header {
    version: u8,
    frames: Vec<u8>,
    audio_offset: u64,
    has_offsets: bool,
}

impl Mp3Header {
    fn read(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut header = [0; 10];
        file.read_exact(&mut header)?;
        if &header[..3] != b"ID3" {
            return Ok(Self {
                version: 4,
                frames: Vec::new(),
                audio_offset: 0,
                has_offsets: false,
            });
        }
        let version = header[3];
        if ![3, 4].contains(&version) || header[4] != 0 || header[5] != 0 {
            return Err("Unsupported ID3 header version or flags".into());
        }
        let size = decode_size(header[6..10].try_into()?, 4)?;
        if size > 32 * 1024 * 1024 || size as u64 + 10 >= file.metadata()?.len() {
            return Err("ID3 header is oversized or extends past the audio".into());
        }
        let mut body = vec![0; size];
        file.read_exact(&mut body)?;
        let mut remaining = body.as_slice();
        let mut frames = Vec::new();
        let mut has_offsets = false;
        while !remaining.is_empty() {
            if remaining[0] == 0 && remaining.iter().all(|&byte| byte == 0) {
                break;
            }
            let head = remaining.get(..10).ok_or("Truncated ID3 frame header")?;
            if !head[..4]
                .iter()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            {
                return Err("Unexpected ID3 frame ID".into());
            }
            let length = decode_size(head[4..8].try_into()?, version)?;
            let frame = remaining.get(..10 + length).ok_or("Truncated ID3 frame")?;
            if matches!(&head[..4], b"CHAP" | b"ASPI") {
                has_offsets = true;
            }
            if !is_qa_frame(frame) {
                frames.extend_from_slice(frame);
            }
            remaining = &remaining[frame.len()..];
        }
        Ok(Self {
            version,
            frames,
            audio_offset: size as u64 + 10,
            has_offsets,
        })
    }

    fn replace_qa(&self, source: &Path, destination: &Path, values: &[String; 4]) -> Result<()> {
        let mut body = self.frames.clone();
        for (key, value) in FIELDS.into_iter().zip(values) {
            let payload = format!("\0{key}\0{value}");
            body.extend_from_slice(b"TXXX");
            let size = (payload.len() as u32).to_be_bytes();
            if self.version == 4 {
                body.extend_from_slice(&synchsafe(payload.len()));
            } else {
                body.extend_from_slice(&size);
            }
            body.extend_from_slice(&[0; 2]);
            body.extend_from_slice(payload.as_bytes());
        }
        let used = self.audio_offset.saturating_sub(10) as usize;
        if body.len() > used && self.has_offsets {
            return Err("Existing metadata can contain file offsets. There is insufficient ID3 padding to preserve them.".into());
        }
        body.resize(used.max(body.len()), 0);
        let mut output = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(destination)?;
        output.write_all(b"ID3")?;
        output.write_all(&[self.version, 0, 0])?;
        output.write_all(&synchsafe(body.len()))?;
        output.write_all(&body)?;
        let mut input = File::open(source)?;
        input.seek(SeekFrom::Start(self.audio_offset))?;
        io::copy(&mut input, &mut output)?;
        Ok(())
    }
}

fn is_qa_frame(frame: &[u8]) -> bool {
    if &frame[..4] != b"TXXX" || frame[8..10] != [0; 2] {
        return false;
    }
    let Some((&encoding, content)) = frame[10..].split_first() else {
        return false;
    };
    if !matches!(encoding, 0 | 3) {
        // Leave opaque encodings alone. Duplicate-field verification will reject
        // the write if one of these frames already contains a QA field.
        return false;
    }
    let description = content.split(|&byte| byte == 0).next().unwrap_or_default();
    FIELDS.iter().any(|key| key.as_bytes() == description)
}

fn decode_size(bytes: [u8; 4], version: u8) -> Result<usize> {
    if version == 3 {
        return Ok(u32::from_be_bytes(bytes) as usize);
    }
    if bytes.into_iter().any(|byte| byte >= 128) {
        return Err("Invalid synchsafe ID3 size".into());
    }
    Ok(bytes
        .into_iter()
        .fold(0_usize, |value, byte| (value << 7) | usize::from(byte)))
}

fn synchsafe(size: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| ((size >> shift) & 0x7f) as u8)
}

fn after_id3(path: &Path, offset: u64) -> Result<String> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn sync_dir(_path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(_path)?.sync_all()?;
    Ok(())
}
