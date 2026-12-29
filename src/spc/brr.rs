//! SNES BRR sample decoding.

#[derive(Clone, Debug)]
pub struct DecodedSample {
    pub pcm: Vec<i16>,
    pub loop_start: Option<usize>,
}

pub fn decode_brr(data: &[u8], loop_offset: Option<usize>) -> Option<DecodedSample> {
    if data.len() < 9 {
        return None;
    }
    let mut pcm = Vec::new();
    let mut prev1 = 0i32;
    let mut prev2 = 0i32;
    let mut offset = 0usize;
    let mut ended = false;
    while offset + 9 <= data.len() {
        let header = data[offset];
        let shift = header >> 4;
        let filter = (header >> 2) & 0x03;
        let end = header & 0x01 != 0;
        for index in 0..8 {
            let byte = data[offset + 1 + index];
            for nibble in [byte >> 4, byte & 0x0f] {
                let mut sample = nibble as i32;
                if sample >= 8 {
                    sample -= 16;
                }
                sample = if shift <= 12 {
                    (sample << shift) >> 1
                } else {
                    (sample >> 3) << 12
                };
                sample = match filter {
                    1 => sample + ((prev1 * 15) >> 5),
                    2 => sample + ((prev1 * 61) >> 6) - ((prev2 * 15) >> 5),
                    3 => sample + ((prev1 * 115) >> 7) - ((prev2 * 13) >> 4),
                    _ => sample,
                };
                sample = sample.clamp(-32768, 32767);
                prev2 = prev1;
                prev1 = sample;
                pcm.push(sample as i16);
            }
        }
        offset += 9;
        if end {
            ended = true;
            break;
        }
        if pcm.len() > 32_000 * 8 {
            break;
        }
    }
    if !ended || pcm.is_empty() {
        return None;
    }
    let loop_start = loop_offset.and_then(|start| {
        if start % 9 == 0 {
            Some((start / 9) * 16)
        } else {
            None
        }
    });
    Some(DecodedSample { pcm, loop_start })
}

pub fn wav_bytes(pcm: &[i16], sample_rate: u32) -> Result<Vec<u8>, String> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::new(&mut cursor, spec).map_err(|error| error.to_string())?;
        for sample in pcm {
            writer
                .write_sample(*sample)
                .map_err(|error| error.to_string())?;
        }
        writer.finalize().map_err(|error| error.to_string())?;
    }
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_silent_end_block() {
        let mut block = [0u8; 9];
        block[0] = 0x01;
        let decoded = decode_brr(&block, None).expect("end block");
        assert_eq!(decoded.pcm.len(), 16);
        assert!(decoded.pcm.iter().all(|sample| *sample == 0));
    }
}
