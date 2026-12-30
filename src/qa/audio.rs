use std::{fs::File, io, path::Path};

use sha2::{Digest, Sha256};
use songwalker_core::qa::{AudioScanner, Encoding, Report};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{CODEC_TYPE_AAC, CODEC_TYPE_MP3, CODEC_TYPE_NULL, CODEC_TYPE_VORBIS, DecoderOptions},
    errors::Error,
    formats::{FormatOptions, FormatReader},
    io::MediaSourceStream,
    meta::MetadataOptions,
    probe::Hint,
};

pub(super) struct Input {
    format: Box<dyn FormatReader>,
}

impl Input {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let input = MediaSourceStream::new(Box::new(file), Default::default());
        let probed = symphonia::default::get_probe()
            .format(
                &Hint::new(),
                input,
                &FormatOptions {
                    enable_gapless: true,
                    ..FormatOptions::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|e| e.to_string())?;
        Ok(Self {
            format: probed.format,
        })
    }

    pub fn analyze(mut self, scan: bool) -> Result<(String, Option<Report>), String> {
        let track = self
            .format
            .default_track()
            .filter(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or("No supported audio track found")?;
        let id = track.id;
        let params = track.codec_params.clone();
        let is_lossy = [CODEC_TYPE_MP3, CODEC_TYPE_AAC, CODEC_TYPE_VORBIS].contains(&params.codec);
        let mut hash = Sha256::new();
        hash.update(format!(
            "{:?}:{:?}:{:?}:{:?}",
            params.codec, params.sample_rate, params.channels, params.bits_per_sample
        ));
        if let Some(extra) = &params.extra_data {
            hash.update(extra);
        }
        let mut decoder = scan
            .then(|| {
                symphonia::default::get_codecs().make(&params, &DecoderOptions { verify: true })
            })
            .transpose()
            .map_err(|e| e.to_string())?;
        let mut scanner = None;
        let mut observed_signal = None;
        let mut decoded_frames = 0_u64;
        let mut packets = 0_u64;
        let mut staging = None;
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(Error::IoError(error)) if error.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(error) => return Err(format!("Audio packet could not be read: {error}")),
            };
            if packet.track_id() != id {
                continue;
            }
            packets += 1;
            hash.update((packet.data.len() as u64).to_le_bytes());
            hash.update(packet.ts.to_le_bytes());
            hash.update(packet.dur.to_le_bytes());
            hash.update(&packet.data);
            if let Some(decoder) = &mut decoder {
                let audio = decoder
                    .decode(&packet)
                    .map_err(|e| format!("Audio packet could not be decoded: {e}"))?;
                let spec = *audio.spec();
                if observed_signal.is_some_and(|previous| previous != spec) {
                    return Err("Channel layout or sample rate changed during playback".into());
                }
                if audio.frames() == 0 {
                    continue;
                }
                decoded_frames += audio.frames() as u64;
                if scanner.is_none() {
                    observed_signal = Some(spec);
                    let encoding = if is_lossy {
                        Encoding::Lossy
                    } else {
                        Encoding::Pcm
                    };
                    let mut meter =
                        AudioScanner::new(spec.rate, spec.channels.count(), encoding, None)?;
                    let map = spec.channels.iter().map(channel_map).collect::<Vec<_>>();
                    meter.set_channel_map(&map)?;
                    scanner = Some(meter);
                }
                let capacity = audio.capacity() as u64;
                if staging.as_ref().is_none_or(|buffer: &SampleBuffer<f32>| {
                    buffer.capacity() < capacity as usize * spec.channels.count()
                }) {
                    staging = Some(SampleBuffer::<f32>::new(capacity, spec));
                }
                let buffer = staging.as_mut().ok_or("Could not allocate decode buffer")?;
                buffer.copy_interleaved_ref(audio);
                scanner
                    .as_mut()
                    .ok_or("Missing signal meter")?
                    .add(buffer.samples())?;
            }
        }
        if packets == 0 {
            return Err("No audio packets found".into());
        }
        if let Some(decoder) = &mut decoder {
            if decoder.finalize().verify_ok == Some(false) {
                return Err("Encoded audio failed its integrity check".into());
            }
            // Lossless container counts are exact. Lossy counts can include encoder padding.
            if !is_lossy
                && params
                    .n_frames
                    .is_some_and(|expected| decoded_frames < expected)
            {
                return Err("Audio ended before the declared frame count".into());
            }
            if scanner.is_none() {
                return Err("Audio packets contained no decoded frames".into());
            }
        }
        Ok((
            format!("{:x}", hash.finalize()),
            scanner.map(AudioScanner::finish).transpose()?,
        ))
    }
}

fn channel_map(channel: symphonia::core::audio::Channels) -> songwalker_core::qa::LoudnessChannel {
    use songwalker_core::qa::LoudnessChannel as L;
    use symphonia::core::audio::Channels as C;
    match channel {
        C::FRONT_LEFT => L::Left,
        C::FRONT_RIGHT => L::Right,
        C::FRONT_CENTRE => L::Center,
        C::REAR_LEFT | C::SIDE_LEFT => L::LeftSurround,
        C::REAR_RIGHT | C::SIDE_RIGHT => L::RightSurround,
        C::REAR_CENTRE => L::Mp180,
        C::FRONT_LEFT_CENTRE => L::MpSC,
        C::FRONT_RIGHT_CENTRE => L::MmSC,
        C::TOP_CENTRE => L::Tp000,
        C::TOP_FRONT_LEFT => L::Up030,
        C::TOP_FRONT_RIGHT => L::Um030,
        C::TOP_FRONT_CENTRE => L::Up000,
        C::TOP_REAR_LEFT => L::Up135,
        C::TOP_REAR_RIGHT => L::Um135,
        C::TOP_REAR_CENTRE => L::Up180,
        _ => L::Unused,
    }
}
