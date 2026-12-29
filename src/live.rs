use songwalker_core::{
    dsp::engine::{AudioEngine, RenderCursor},
    package::{SongPackage, score_timing},
};
use std::{
    error::Error,
    fs::File,
    io::{self, BufWriter, Read, Write},
};

const RATE: u32 = 44_100;
const BLOCK: usize = 1_024;

pub fn load_audio(path: &str, rate: u32) -> Result<(SongPackage, AudioEngine), Box<dyn Error>> {
    let extension = path.to_ascii_lowercase();
    if extension.ends_with(".swa") {
        let archive = crate::song_archive::read(path)?;
        let score = SongPackage::compile(&archive.playback_source(None)?)?;
        let engine = crate::archive_audio::prepare(&archive, &score, rate)?;
        return Ok((score, engine));
    }
    let file = File::open(path)?;
    let score = if extension.ends_with(".json") {
        SongPackage::read(file)?
    } else {
        let mut source = String::new();
        file.take(256 * 1024 + 1).read_to_string(&mut source)?;
        SongPackage::compile(&source)?
    };
    if !score.required_presets().is_empty() {
        return Err("Use an archive with pinned embedded samples for native preset playback".into());
    }
    let mut engine = AudioEngine::new(f64::from(rate));
    prepare_chip_files(path, &score, &mut engine)?;
    Ok((score, engine))
}

fn prepare_chip_files(song_path: &str, score: &SongPackage, engine: &mut AudioEngine) -> Result<(), Box<dyn Error>> {
    let base = std::path::Path::new(song_path).parent().unwrap_or_else(|| std::path::Path::new("."));
    for event in &score.score().events {
        let songwalker_core::compiler::EventKind::Note { instrument, .. } = &event.kind else { continue };
        let Some(settings) = &instrument.chip else { continue };
        if songwalker_core::chip::file_bytes(&settings.file).is_some() {
            continue;
        }
        let bytes = if settings.file.starts_with("https://") {
            return Err(format!("Native playback needs the chip file '{}' beside the song or in an archive", settings.file).into());
        } else {
            std::fs::read(base.join(&settings.file))?
        };
        songwalker_core::chip::provide_file(&settings.file, bytes);
    }
    engine.prepare_chips(score.score())?;
    Ok(())
}

pub fn command(args: &[String]) -> Result<(), Box<dyn Error>> {
    let [mode, input, arguments @ ..] = args else {
        return Err("Expected a .sw, .swa, or compiled score path".into());
    };
    let (score, engine) = load_audio(input, RATE)?;
    if mode == "serve" {
        let (bind, root, held) = match arguments {
            [] => ("127.0.0.1:48719", None, None),
            [bind] => (bind.as_str(), None, None),
            [bind, root] => (bind.as_str(), Some(root.as_str()), None),
            [bind, root, held] => (bind.as_str(), Some(root.as_str()), Some(held.as_str())),
            _ => return Err("Expected serve <score> [address [chord-track [held-track]]]".into()),
        };
        let cues = root
            .map(|track| songwalker_core::cues::timeline(&score, track, held))
            .transpose()?;
        return serve(score, engine, bind, cues);
    }
    let mut cursor = engine.render_cursor(score.score());
    match (mode.as_str(), arguments) {
        ("describe", []) => {
            let timing = score_timing(score.score())?;
            println!(
                "{}",
                serde_json::json!({
                    "sample_rate": RATE,
                    "channels": 2,
                    "encoding": "s16le",
                    "frames": cursor.remaining(),
                    "tempo": timing.bpm,
                    "tuning_hz": timing.tuning_hz,
                })
            );
        }
        ("stream-pcm", []) => write_pcm(&mut cursor, None)?,
        ("stream-pcm", [start]) => {
            cursor.seek(start.parse()?);
            write_pcm(&mut cursor, None)?;
        }
        ("stream-pcm", [start, count]) => {
            cursor.seek(start.parse()?);
            write_pcm(&mut cursor, Some(count.parse()?))?;
        }
        _ => return Err("Expected describe <score> or stream-pcm <score> [frame] [count]".into()),
    }
    Ok(())
}

fn write_pcm(cursor: &mut RenderCursor, count: Option<usize>) -> io::Result<()> {
    let mut left = [0.0; BLOCK];
    let mut right = [0.0; BLOCK];
    let mut bytes = [0; BLOCK * 4];
    let mut writer = BufWriter::new(io::stdout().lock());
    let mut remaining = count.unwrap_or(usize::MAX).min(cursor.remaining());
    while remaining > 0 {
        let requested = BLOCK.min(remaining);
        let written = cursor.render_stereo_into(&mut left[..requested], &mut right[..requested]);
        encode_pcm(&left, &right, &mut bytes, written);
        writer.write_all(&bytes[..written * 4])?;
        remaining -= written;
    }
    writer.flush()
}

fn encode_pcm(left: &[f64], right: &[f64], bytes: &mut [u8], frames: usize) {
    for frame in 0..frames {
        let encode = |value: f64| (value * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        bytes[frame * 4..frame * 4 + 2].copy_from_slice(&encode(left[frame]).to_le_bytes());
        bytes[frame * 4 + 2..frame * 4 + 4].copy_from_slice(&encode(right[frame]).to_le_bytes());
    }
}

fn wav_header(frames: usize) -> [u8; 44] {
    let bytes = (frames * 4) as u32;
    let mut header = [0; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&2u16.to_le_bytes());
    header[24..28].copy_from_slice(&RATE.to_le_bytes());
    header[28..32].copy_from_slice(&(RATE * 4).to_le_bytes());
    header[32..34].copy_from_slice(&4u16.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&bytes.to_le_bytes());
    header
}

struct WavStream {
    cursor: RenderCursor,
    header: [u8; 44],
    position: usize,
    end: usize,
    block: [u8; BLOCK * 4],
    next_byte: usize,
    block_end: usize,
}

impl WavStream {
    fn new(mut cursor: RenderCursor, frames: usize, start: usize, end: usize) -> Self {
        cursor.seek(start.saturating_sub(44) / 4);
        Self {
            cursor,
            header: wav_header(frames),
            position: start,
            end,
            block: [0; BLOCK * 4],
            next_byte: start.saturating_sub(44) % 4,
            block_end: 0,
        }
    }
}

impl Read for WavStream {
    fn read(&mut self, destination: &mut [u8]) -> io::Result<usize> {
        let limit = destination.len().min(self.end - self.position);
        if limit == 0 {
            return Ok(0);
        }
        if self.position < 44 {
            let count = limit.min(44 - self.position);
            destination[..count]
                .copy_from_slice(&self.header[self.position..self.position + count]);
            self.position += count;
            return Ok(count);
        }
        if self.next_byte >= self.block_end {
            let first_byte = if self.block_end == 0 {
                self.next_byte
            } else {
                0
            };
            let mut left = [0.0; BLOCK];
            let mut right = [0.0; BLOCK];
            let frames = self.cursor.render_stereo_into(&mut left, &mut right);
            if frames == 0 {
                return Ok(0);
            }
            encode_pcm(&left, &right, &mut self.block, frames);
            self.next_byte = first_byte;
            self.block_end = frames * 4;
        }
        let count = limit.min(self.block_end - self.next_byte);
        destination[..count].copy_from_slice(&self.block[self.next_byte..self.next_byte + count]);
        self.position += count;
        self.next_byte += count;
        Ok(count)
    }
}

// An end-exclusive single HTTP byte range. Other requests get a 416.
fn requested_range(value: &str, length: usize) -> Option<(usize, usize)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    if start.is_empty() {
        let suffix: usize = end.parse().ok()?;
        return (suffix > 0).then_some((length.saturating_sub(suffix), length));
    }
    let start: usize = start.parse().ok()?;
    let end = if end.is_empty() {
        length
    } else {
        end.parse::<usize>().ok()?.saturating_add(1).min(length)
    };
    (start < end).then_some((start, end))
}

fn header(name: &str, value: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(name, value).expect("fixed HTTP header")
}

fn serve(
    score: SongPackage,
    engine: AudioEngine,
    address: &str,
    cues: Option<songwalker_core::cues::Timeline>,
) -> Result<(), Box<dyn Error>> {
    use std::{net::SocketAddrV4, sync::Arc};
    let address: SocketAddrV4 = address.parse()?;
    if !address.ip().is_loopback() && !address.ip().is_private() {
        return Err("Bind the source to loopback or a private LAN IPv4 address".into());
    }
    let server = tiny_http::Server::http(address).map_err(|err| err.to_string())?;
    let bound = server
        .server_addr()
        .to_ip()
        .ok_or("Expected an IPv4 listener")?;
    let url = format!("http://{bound}");
    println!("{url}/playlist.m3u");

    let frames = engine.render_cursor(score.score()).remaining();
    if frames == 0 {
        return Err("The score has no playable audio".into());
    }
    let length = 44 + frames * 4;
    let server = Arc::new(server);
    let score = Arc::new(score);
    let cues = cues
        .map(|timeline| format!("#EXT-CT-VISUALIZER:{}\n", serde_json::json!(timeline)))
        .unwrap_or_default();
    let mut workers = Vec::new();
    for _ in 0..4 {
        let cues = cues.clone();
        let (server, score, engine, url) = (
            Arc::clone(&server),
            Arc::clone(&score),
            engine.clone(),
            url.clone(),
        );
        workers.push(std::thread::spawn(move || {
            use tiny_http::{Method, Response, StatusCode};
            for request in server.incoming_requests() {
                let response_headers = [
                    header("Access-Control-Allow-Origin", "*"),
                    header("Cache-Control", "no-store"),
                ];
                if request.method() == &Method::Options {
                    let _ = request.respond(
                        Response::empty(204)
                            .with_header(header("Access-Control-Allow-Origin", "*"))
                            .with_header(header("Access-Control-Allow-Headers", "Range"))
                            .with_header(header(
                                "Access-Control-Allow-Methods",
                                "GET, HEAD, OPTIONS",
                            )),
                    );
                    continue;
                }
                if !matches!(request.method(), Method::Get | Method::Head) {
                    let _ = request.respond(Response::empty(405));
                    continue;
                }
                match request.url() {
                    "/playlist.m3u" => {
                        let response = Response::from_string(format!(
                            "#EXTM3U\n#EXTINF:{},Songwalker Live\n{cues}{url}/song.wav\n",
                            frames / RATE as usize
                        ))
                        .with_header(header("Content-Type", "audio/x-mpegurl"))
                        .with_header(response_headers[0].clone())
                        .with_header(response_headers[1].clone());
                        let _ = request.respond(response);
                    }
                    "/song.wav" => {
                        let range = request
                            .headers()
                            .iter()
                            .find(|item| item.field.equiv("Range"));
                        let Some((start, end)) = range.map_or(Some((0, length)), |item| {
                            requested_range(item.value.as_str(), length)
                        }) else {
                            let _ = request.respond(Response::empty(416).with_header(header(
                                "Content-Range",
                                &format!("bytes */{length}"),
                            )));
                            continue;
                        };
                        let mut headers = response_headers.to_vec();
                        headers.extend([
                            header("Content-Type", "audio/wav"),
                            header("Accept-Ranges", "bytes"),
                        ]);
                        if range.is_some() {
                            headers.push(header(
                                "Content-Range",
                                &format!("bytes {start}-{}/{length}", end - 1),
                            ));
                        }
                        let status = StatusCode(if range.is_some() { 206 } else { 200 });
                        if request.method() == &Method::Head {
                            let _ = request.respond(
                                Response::new(
                                    status,
                                    headers,
                                    io::empty(),
                                    Some(end - start),
                                    None,
                                )
                                .with_chunked_threshold(usize::MAX),
                            );
                        } else {
                            let stream = WavStream::new(
                                engine.render_cursor(score.score()),
                                frames,
                                start,
                                end,
                            );
                            let _ = request.respond(
                                Response::new(status, headers, stream, Some(end - start), None)
                                    .with_chunked_threshold(usize::MAX),
                            );
                        }
                    }
                    _ => {
                        let _ = request.respond(Response::empty(404));
                    }
                }
            }
        }));
    }
    for worker in workers {
        worker
            .join()
            .map_err(|_| "Songwalker HTTP worker stopped")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_byte_ranges_resume_without_losing_the_note_or_wav_alignment() {
        let song = SongPackage::compile("voice(); track voice() { A4*8@2 2 }").unwrap();
        let engine = AudioEngine::new(f64::from(RATE));
        let frames = engine.render_cursor(song.score()).remaining();
        let length = 44 + 4 * frames;
        let mut full = Vec::new();
        WavStream::new(engine.render_cursor(song.score()), frames, 0, length)
            .read_to_end(&mut full)
            .unwrap();
        for value in [
            "bytes=25-63",
            "bytes=95279-97327",
            "bytes=-101",
            "bytes=88-",
        ] {
            let (start, end) = requested_range(value, length).unwrap();
            let mut output = Vec::new();
            WavStream::new(engine.render_cursor(song.score()), frames, start, end)
                .read_to_end(&mut output)
                .unwrap();
            assert_eq!(output, full[start..end]);
        }
        assert!(requested_range("bytes=1-2,3-4", length).is_none());
        assert!(requested_range("bytes=9999999-", length).is_none());
    }
}
