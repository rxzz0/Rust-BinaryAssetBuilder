use super::binary::BinaryData;
use super::{declaration_id, encode_words, validate_attributes};
use crate::compile::{
    CompiledAsset, Compiler, CustomData, has_content, hash_source_file, hash_source_file_with,
    hash_xml, invalid, memory_stream_hash, required,
};
use crate::hash::fast_hash_with_signed_tail;
use roxmltree::Node;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

mod resample;
mod xas;

pub(in crate::compile) struct AudioFileInput {
    name: String,
    id: crate::manifest::AssetId,
    file: std::path::PathBuf,
    codec: u8,
    streamed: bool,
    sample_rate: Option<String>,
    subtitle: Option<String>,
    xml_hash: io::Result<u32>,
}

impl Compiler<'_> {
    pub(in crate::compile) fn compile_mp3_passthrough(
        &self,
        node: Node<'_, '_>,
        path: &Path,
        source: &str,
    ) -> io::Result<CompiledAsset> {
        let (name, id) = declaration_id(node, path)?;
        validate_attributes(
            node,
            &["id", "File", "SubtitleStringName", "IsStreamed"],
            path,
        )?;
        if has_content(node) {
            return Err(invalid(path, "unexpected AudioFileMP3Passthrough content"));
        }
        let file = self.resolve(path, required(node, "File", path)?)?;
        let streamed = match node.attribute("IsStreamed").unwrap_or("true").trim() {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => return Err(invalid(path, "invalid IsStreamed")),
        };
        validate_mp3(&file)?;
        let file_hash = hash_source_file(&file, &mut io::sink())?;
        let file_stem = file
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| invalid(&file, "invalid MP3 file name"))?;
        let default_subtitle = format!("DIALOGEVENT:{}SubTitle", file_stem.to_ascii_lowercase());
        let mut data = BinaryData {
            payload: vec![0; 0x10],
            relocations: Vec::new(),
            path,
        };
        data.string(
            4,
            node.attribute("SubtitleStringName")
                .unwrap_or(&default_subtitle),
        )?;
        data.payload[0xc] = 2;
        data.payload[0xd] = u8::from(streamed);
        data.relocations.push(u32::MAX);
        Ok(CompiledAsset {
            id,
            type_hash: 0x927b_908a,
            instance_hash: hash_xml(node, 0xa83e_0799, path)?
                ^ memory_stream_hash(file_hash.to_le_bytes().to_vec()),
            name: format!("AudioFileMP3Passthrough:{name}"),
            source: source.to_owned(),
            payload: data.payload,
            relocations: encode_words(data.relocations),
            imports: Vec::new(),
            references: Vec::new(),
            weak_references: Vec::new(),
            custom_data: Some(CustomData::Source(file, file_hash)),
            tokenized: false,
            sort_order: 39,
        })
    }
    pub(in crate::compile) fn compile_audio_file(
        &self,
        node: Node<'_, '_>,
        path: &Path,
        source: &str,
    ) -> io::Result<CompiledAsset> {
        let input = self.prepare_audio_file(node, path)?;
        input.encode(path, source)
    }

    pub(in crate::compile) fn prepare_audio_file(
        &self,
        node: Node<'_, '_>,
        path: &Path,
    ) -> io::Result<AudioFileInput> {
        let (name, id) = declaration_id(node, path)?;
        validate_attributes(
            node,
            &[
                "id",
                "File",
                "PCCompression",
                "PCSampleRate",
                "PCQuality",
                "IsStreamedOnPC",
                "SubtitleStringName",
                "GUIPreset",
                "XenonSampleRate",
                "XenonCompression",
                "XenonQuality",
                "IsStreamedOnXenon",
                "PS3SampleRate",
                "PS3Compression",
                "PS3Quality",
                "IsStreamedOnPS3",
            ],
            path,
        )?;
        if has_content(node) {
            return Err(invalid(path, "unexpected AudioFile content"));
        }
        let file = self.resolve(path, required(node, "File", path)?)?;
        let is_sound = file
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name.eq_ignore_ascii_case("sounds"));
        let compression =
            node.attribute("PCCompression")
                .unwrap_or(if is_sound { "XAS" } else { "NONE" });
        let codec = match compression {
            // The RA3 SDK's WAV compiler falls back to PCM for EALAYER3.
            "NONE" | "EALAYER3" => 2,
            "XAS" => 4,
            _ => {
                return Err(invalid(
                    path,
                    format!("unsupported PC audio compression {compression}"),
                ));
            }
        };
        let streamed = match node.attribute("IsStreamedOnPC").map(str::trim) {
            None => !is_sound,
            Some("true" | "1") => true,
            Some("false" | "0") => false,
            Some(_) => return Err(invalid(path, "invalid IsStreamedOnPC")),
        };
        Ok(AudioFileInput {
            name: name.to_owned(),
            id,
            file,
            codec,
            streamed,
            sample_rate: node.attribute("PCSampleRate").map(str::to_owned),
            subtitle: node.attribute("SubtitleStringName").map(str::to_owned),
            xml_hash: hash_xml(node, 0x8fe7_9286, path),
        })
    }
}

impl AudioFileInput {
    pub(in crate::compile) fn encode(self, path: &Path, source: &str) -> io::Result<CompiledAsset> {
        let Self {
            name,
            id,
            file,
            codec,
            streamed,
            sample_rate,
            subtitle,
            xml_hash,
        } = self;
        let mut bytes = Vec::new();
        let file_hash = hash_source_file_with(&file, &mut bytes, fast_hash_with_signed_tail)?;
        let mut wave = Wave::parse(&bytes, &file)?;
        let resampled;
        if let Some(rate) = sample_rate {
            let rate = rate
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|rate| (400..=96000).contains(rate))
                .ok_or_else(|| {
                    invalid(path, "AudioFile sample rate must be between 400 and 96000")
                })?;
            if rate != wave.rate {
                let ratio = rate as f32 / wave.rate as f32;
                let frames = wave.frames() as f32 * ratio;
                if frames > 1.0 {
                    if frames as u32 > 0x1fff_ffff {
                        return Err(invalid(&file, "AudioFile is too long"));
                    }
                    resampled = resample::samples(&wave, ratio, frames as usize)?;
                    wave.samples = &resampled;
                    wave.sample_bytes = 2;
                }
                wave.rate = rate;
            }
        }
        let frames = wave.frames();
        if frames == 0 || frames > 0x1fff_ffff {
            return Err(invalid(&file, "AudioFile is too long"));
        }
        let mut header = vec![codec, ((wave.channels - 1) << 2) | (wave.rate >> 16) as u8];
        header.extend((wave.rate as u16).to_be_bytes());
        header.extend((frames | if streamed { 0x4000_0000 } else { 0 }).to_be_bytes());
        let cdata = if codec == 4 {
            xas::encode(&wave, streamed, &header)
        } else {
            pcm_data(&wave, streamed, &header)
        };
        let mut data = BinaryData {
            payload: vec![0; 0x20],
            relocations: Vec::new(),
            path,
        };
        let file_stem = file
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| invalid(&file, "invalid WAV file name"))?;
        let default_subtitle = format!("DIALOGEVENT:{}SubTitle", file_stem.to_ascii_lowercase());
        data.string(4, subtitle.as_deref().unwrap_or(&default_subtitle))?;
        data.word(0xc, frames);
        data.word(0x10, wave.rate);
        data.payload[0x1c] = wave.channels;
        if streamed {
            let offset = data.allocate(0x14, header.len())?;
            data.payload[offset..].copy_from_slice(&header);
            data.word(0x18, header.len() as u32);
        }
        data.relocations.push(u32::MAX);
        Ok(CompiledAsset {
            id,
            type_hash: 0x53c8_1e47,
            instance_hash: xml_hash? ^ memory_stream_hash(file_hash.to_le_bytes().to_vec()),
            name: format!("AudioFile:{name}"),
            source: source.to_owned(),
            payload: data.payload,
            relocations: encode_words(data.relocations),
            imports: Vec::new(),
            references: Vec::new(),
            weak_references: Vec::new(),
            custom_data: Some(CustomData::Bytes(cdata)),
            tokenized: false,
            sort_order: 39,
        })
    }
}

fn validate_mp3(path: &Path) -> io::Result<()> {
    let mut file = std::fs::File::open(path)?;
    let mut header = [0; 4];
    let read_header = |file: &mut std::fs::File, bytes: &mut [u8]| {
        file.read_exact(bytes).map_err(|err| {
            if err.kind() == io::ErrorKind::UnexpectedEof {
                invalid(path, "expected MPEG Layer III audio")
            } else {
                err
            }
        })
    };
    read_header(&mut file, &mut header)?;
    if &header[..3] == b"ID3" {
        let mut tag = [0; 6];
        read_header(&mut file, &mut tag)?;
        if tag[2..].iter().any(|&byte| byte >= 128) {
            return Err(invalid(path, "invalid ID3 tag size"));
        }
        let size = tag[2..]
            .iter()
            .fold(0u64, |size, &byte| (size << 7) | u64::from(byte));
        let footer_size = if tag[1] & 0x10 != 0 { 10 } else { 0 };
        file.seek(SeekFrom::Current((size + footer_size) as i64))?;
        read_header(&mut file, &mut header)?;
    }
    if header[0] != 0xff
        || header[1] & 0xe6 != 0xe2
        || header[1] & 0x18 == 0x08
        || header[2] >> 4 == 0xf
        || header[2] & 0x0c == 0x0c
    {
        return Err(invalid(path, "expected MPEG Layer III audio"));
    }
    Ok(())
}

struct Wave<'a> {
    rate: u32,
    channels: u8,
    sample_bytes: usize,
    samples: &'a [u8],
}

impl<'a> Wave<'a> {
    fn parse(bytes: &'a [u8], path: &Path) -> io::Result<Self> {
        if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
            return Err(invalid(path, "expected a RIFF/WAVE file"));
        }
        let mut chunks = &bytes[12..];
        let (mut format, mut samples) = (None, None);
        while let Some((header, rest)) = chunks.split_first_chunk::<8>() {
            let size = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
            let (chunk, remaining) = rest
                .split_at_checked(size)
                .ok_or_else(|| invalid(path, "truncated WAV chunk"))?;
            match &header[..4] {
                b"fmt " => format = Some(chunk),
                b"data" => samples = Some(chunk),
                _ => {}
            }
            chunks = remaining.get(size % 2..).unwrap_or_default();
        }
        let format = format
            .filter(|format| format.len() >= 16)
            .ok_or_else(|| invalid(path, "missing WAV format"))?;
        let samples = samples.ok_or_else(|| invalid(path, "missing WAV samples"))?;
        let word = |offset| u16::from_le_bytes(format[offset..offset + 2].try_into().unwrap());
        let channels = word(2);
        let rate = u32::from_le_bytes(format[4..8].try_into().unwrap());
        let supported_format = word(0) == 1
            || (word(0) == 0xfffe
                && format.get(24..40)
                    == Some(b"\x01\x00\x00\x00\x00\x00\x10\x00\x80\x00\x00\xaa\x00\x38\x9b\x71"));
        let bits = word(14);
        let sample_bytes = usize::from(bits / 8);
        if !supported_format
            || !(1..=64).contains(&channels)
            || !matches!(bits, 8 | 16 | 24)
            || usize::from(word(12)) != usize::from(channels) * sample_bytes
            || rate == 0
            || rate > 0x3_ffff
            || !samples
                .len()
                .is_multiple_of(usize::from(channels) * sample_bytes)
        {
            return Err(invalid(
                path,
                "expected 8-, 16-, or 24-bit PCM WAV with 1 to 64 channels",
            ));
        }
        Ok(Self {
            rate,
            channels: channels as u8,
            sample_bytes,
            samples,
        })
    }

    fn frames(&self) -> u32 {
        (self.samples.len() / (self.sample_bytes * usize::from(self.channels))) as u32
    }

    fn channel_order(&self) -> impl ExactSizeIterator<Item = usize> + Clone + use<> {
        let surround_order: Option<&[usize]> = match self.channels {
            4 => Some(&[0, 1, 3, 2]),
            6 => Some(&[0, 2, 1, 4, 5, 3]),
            _ => None,
        };
        (0..usize::from(self.channels))
            .map(move |channel| surround_order.map_or(channel, |order| order[channel]))
    }

    fn sample(&self, index: usize) -> i16 {
        let start = index * self.sample_bytes;
        let Some(bytes) = self.samples.get(start..start + self.sample_bytes) else {
            return 0;
        };
        match bytes {
            [sample] => (i16::from(*sample) - 128) << 8,
            // EA discards the low byte of packed 24-bit samples before encoding.
            [low, high] | [_, low, high] => i16::from_le_bytes([*low, *high]),
            _ => unreachable!("WAV sample size was validated"),
        }
    }
}

fn pcm_data(wave: &Wave<'_>, streamed: bool, header: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    if !streamed {
        output.extend_from_slice(header);
    }
    let order = wave.channel_order();
    let channels = order.len();
    let frames = wave.frames() as usize;
    let block_frames = if streamed {
        // The SDK converts the block's byte budget to a duration, then back to
        // frames. The double-precision rounding can trim the last frame.
        let rate = f64::from(wave.rate);
        let bytes_per_second = rate * (2 * channels) as f64;
        (2040.0 / bytes_per_second * rate) as usize
    } else {
        frames.max(1)
    };
    for start in (0..frames).step_by(block_frames) {
        let count = (frames - start).min(block_frames);
        let last = streamed && start + count == frames;
        let end = block_header(&mut output, count * 2 * channels, count, last);
        for frame in start..start + count {
            for channel in order.clone() {
                let sample = wave.sample(frame * channels + channel);
                // The SDK's PCM encoder scales signed 16-bit samples toward zero.
                output.extend((sample - sample.signum()).to_be_bytes());
            }
        }
        output.resize(end, 0);
    }
    output
}

fn block_header(out: &mut Vec<u8>, payload: usize, frames: usize, last: bool) -> usize {
    let end = out.len() + 8 + payload;
    // The final streamed block always leaves space for a terminator.
    let end = if last {
        (end + 1).next_multiple_of(64)
    } else {
        end
    };
    let size = (end - out.len()) as u32;
    let tag = if last { 0x8000_0000 } else { 0 };
    out.extend((size | tag).to_be_bytes());
    out.extend((frames as u32).to_be_bytes());
    end
}

#[cfg(test)]
mod tests {
    use super::{Wave, pcm_data};

    #[test]
    fn streamed_pcm_matches_ea_block_boundaries_and_channel_order() {
        for (rate, channels, bytes, frames, encoded_channels) in [
            (22050, 1, 2046, 1019, &[99][..]),
            (400, 2, 2044, 509, &[99, 199]),
            (11024, 4, 2040, 254, &[99, 199, 399, 299]),
            (22050, 6, 2048, 170, &[99, 299, 199, 499, 599, 399]),
            (32000, 1, 2048, 1020, &[99][..]),
            (48000, 2, 2048, 510, &[99, 199]),
            (96000, 4, 2048, 255, &[99, 199, 399, 299]),
        ] {
            let samples: Vec<_> = (1..=channels)
                .flat_map(|channel| (100 * i16::from(channel)).to_le_bytes())
                .collect();
            let samples = samples.repeat(2 * frames);
            let wave = Wave {
                rate,
                channels,
                sample_bytes: 2,
                samples: &samples,
            };
            let output = pcm_data(&wave, true, &[]);
            let word = |offset| u32::from_be_bytes(output[offset..offset + 4].try_into().unwrap());
            assert_eq!(word(0) as usize, bytes);
            assert_eq!(word(4) as usize, frames);
            assert_eq!(word(bytes + 4) as usize, frames);
            assert_eq!(output.len(), (2 * bytes + 1).next_multiple_of(64));
            let frame: Vec<_> = output[8..8 + usize::from(channels) * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(i16::from_be_bytes)
                .collect();
            assert_eq!(frame, encoded_channels);
        }
    }
}
