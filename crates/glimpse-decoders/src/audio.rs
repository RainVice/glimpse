use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

use anyhow::{Context, Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, ImageFormatKind, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes,
};

const MAX_TAG_SCAN_BYTES: usize = 8 * 1024 * 1024;
const WAVEFORM_BARS: usize = 64;

/// Pure-Rust zero-FFI audio metadata, embedded album cover, and WAV waveform decoder.
pub struct AudioDecoder;

impl Decoder for AudioDecoder {
    fn id(&self) -> &'static str {
        "builtin.audio"
    }

    fn priority(&self) -> i32 {
        85
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        if probe.is_dir {
            return false;
        }
        matches!(
            probe.extension.as_deref(),
            Some("mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus")
        )
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("audio decode cancelled");
        }

        let ext = probe.extension.as_deref().unwrap_or("audio");
        let parsed = match ext {
            "wav" => parse_wav(probe)?,
            "flac" => parse_flac(probe)?,
            "mp3" => parse_mp3(probe)?,
            _ => ParsedAudio {
                format: ext.to_ascii_uppercase(),
                ..Default::default()
            },
        };

        let display_title = parsed
            .title
            .clone()
            .unwrap_or_else(|| probe.file_name.clone());

        let mut parts = vec![parsed.format.clone()];
        if let Some(dur) = parsed.duration_secs {
            parts.push(format_duration(dur));
        }
        if let Some(sr) = parsed.sample_rate {
            parts.push(format!("{:.1} kHz", f64::from(sr) / 1000.0));
        }
        if let Some(br) = parsed.bitrate_kbps {
            parts.push(format!("{br} kbps"));
        }
        parts.push(format_bytes(probe.file_size));

        let mut properties = vec![
            PropertyItem::new("Format", parsed.format.clone()),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
        ];
        if let Some(t) = &parsed.title {
            properties.push(PropertyItem::new("Title", t.clone()));
        }
        if let Some(a) = &parsed.artist {
            properties.push(PropertyItem::new("Artist", a.clone()));
        }
        if let Some(alb) = &parsed.album {
            properties.push(PropertyItem::new("Album", alb.clone()));
        }
        if let Some(dur) = parsed.duration_secs {
            properties.push(PropertyItem::new("Duration", format_duration(dur)));
        }
        if let Some(sr) = parsed.sample_rate {
            properties.push(PropertyItem::new("Sample Rate", format!("{sr} Hz")));
        }
        if let Some(ch) = parsed.channels {
            let label = match ch {
                1 => "Mono (1 ch)".to_string(),
                2 => "Stereo (2 ch)".to_string(),
                n => format!("{n} channels"),
            };
            properties.push(PropertyItem::new("Channels", label));
        }
        if let Some(br) = parsed.bitrate_kbps {
            properties.push(PropertyItem::new("Bitrate", format!("{br} kbps")));
        }

        Ok(PreviewDocument {
            title: display_title,
            subtitle: Some(parts.join(" · ")),
            decoder_id: self.id().to_string(),
            body: PreviewBody::Audio {
                format: parsed.format,
                title: parsed.title,
                artist: parsed.artist,
                album: parsed.album,
                duration_secs: parsed.duration_secs,
                sample_rate: parsed.sample_rate,
                channels: parsed.channels,
                bitrate_kbps: parsed.bitrate_kbps,
                cover_art: parsed.cover_art,
                waveform: parsed.waveform,
            },
            properties,
            actions: Vec::new(),
        })
    }
}

#[derive(Default)]
struct ParsedAudio {
    format: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    duration_secs: Option<f64>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    bitrate_kbps: Option<u32>,
    cover_art: Option<(ImageFormatKind, Vec<u8>)>,
    waveform: Vec<u8>,
}

fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let mins = total / 60;
    let rem = total % 60;
    if mins >= 60 {
        format!("{}:{:02}:{:02}", mins / 60, mins % 60, rem)
    } else {
        format!("{mins}:{rem:02}")
    }
}

fn parse_wav(probe: &FileProbe) -> Result<ParsedAudio> {
    let mut out = ParsedAudio {
        format: "WAV (PCM)".to_string(),
        ..Default::default()
    };

    let mut file = File::open(&probe.path)
        .with_context(|| format!("failed to open WAV: {}", probe.path.display()))?;
    let mut header = [0u8; 12];
    if file.read_exact(&mut header).is_err()
        || &header[0..4] != b"RIFF"
        || &header[8..12] != b"WAVE"
    {
        return Ok(out);
    }

    let mut bits_per_sample: u16 = 16;
    let mut data_offset: Option<u64> = None;
    let mut data_size: u64 = 0;

    loop {
        let mut chunk_hdr = [0u8; 8];
        if file.read_exact(&mut chunk_hdr).is_err() {
            break;
        }
        let id = &chunk_hdr[0..4];
        let size = u32::from_le_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]);
        let pos = file.stream_position().unwrap_or(0);

        if id == b"fmt " && size >= 16 {
            let mut fmt_buf = [0u8; 16];
            if file.read_exact(&mut fmt_buf).is_ok() {
                let channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]);
                let sample_rate =
                    u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
                let byte_rate =
                    u32::from_le_bytes([fmt_buf[8], fmt_buf[9], fmt_buf[10], fmt_buf[11]]);
                bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);
                out.channels = Some(channels);
                out.sample_rate = Some(sample_rate);
                if byte_rate > 0 {
                    out.bitrate_kbps = Some((byte_rate * 8) / 1000);
                }
            }
        } else if id == b"data" {
            data_offset = Some(pos);
            data_size = u64::from(size);
            break;
        }

        let next = pos.saturating_add(u64::from(size) + (u64::from(size) & 1));
        if file.seek(SeekFrom::Start(next)).is_err() {
            break;
        }
    }

    if let (Some(sr), Some(ch)) = (out.sample_rate, out.channels) {
        let bytes_per_sec = f64::from(sr) * f64::from(ch) * f64::from(bits_per_sample.max(8) / 8);
        if bytes_per_sec > 0.0 && data_size > 0 {
            out.duration_secs = Some(data_size as f64 / bytes_per_sec);
        }
    }

    if let Some(offset) = data_offset
        && data_size > 0
        && bits_per_sample == 16
    {
        out.waveform = sample_wav_pcm16_waveform(&mut file, offset, data_size);
    }

    Ok(out)
}

fn sample_wav_pcm16_waveform(file: &mut File, offset: u64, data_size: u64) -> Vec<u8> {
    let mut peaks = Vec::with_capacity(WAVEFORM_BARS);
    let step = (data_size / WAVEFORM_BARS as u64).max(2);
    let mut buf = [0u8; 512];

    for i in 0..WAVEFORM_BARS {
        let pos = offset + (i as u64).saturating_mul(step);
        if file.seek(SeekFrom::Start(pos)).is_err() {
            peaks.push(8);
            continue;
        }
        let n = file.read(&mut buf).unwrap_or(0);
        let mut peak: i32 = 0;
        for &[lo, hi] in buf[..n].as_chunks::<2>().0 {
            let sample = i16::from_le_bytes([lo, hi]) as i32;
            peak = peak.max(sample.abs());
        }
        let norm = ((peak as f32 / i16::MAX as f32) * 100.0).clamp(6.0, 100.0) as u8;
        peaks.push(norm);
    }
    peaks
}

fn parse_flac(probe: &FileProbe) -> Result<ParsedAudio> {
    let mut out = ParsedAudio {
        format: "FLAC (Lossless)".to_string(),
        ..Default::default()
    };

    let mut file = File::open(&probe.path)
        .with_context(|| format!("failed to open FLAC: {}", probe.path.display()))?;
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_err() || &magic != b"fLaC" {
        return Ok(out);
    }

    loop {
        let mut hdr = [0u8; 4];
        if file.read_exact(&mut hdr).is_err() {
            break;
        }
        let is_last = (hdr[0] & 0x80) != 0;
        let block_type = hdr[0] & 0x7F;
        let len = ((hdr[1] as usize) << 16) | ((hdr[2] as usize) << 8) | (hdr[3] as usize);

        if len > MAX_TAG_SCAN_BYTES {
            let _ = file.seek(SeekFrom::Current(len as i64));
        } else {
            let mut body = vec![0u8; len];
            if file.read_exact(&mut body).is_err() {
                break;
            }
            match block_type {
                // STREAMINFO
                0 if body.len() >= 18 => {
                    let sr = ((body[10] as u32) << 12)
                        | ((body[11] as u32) << 4)
                        | ((body[12] as u32) >> 4);
                    let channels = (((body[12] >> 1) & 0x07) + 1) as u16;
                    let total_samples: u64 = (((body[13] & 0x0F) as u64) << 32)
                        | ((body[14] as u64) << 24)
                        | ((body[15] as u64) << 16)
                        | ((body[16] as u64) << 8)
                        | (body[17] as u64);
                    if sr > 0 {
                        out.sample_rate = Some(sr);
                        out.channels = Some(channels);
                        if total_samples > 0 {
                            let dur = total_samples as f64 / f64::from(sr);
                            out.duration_secs = Some(dur);
                            if dur > 0.1 {
                                out.bitrate_kbps =
                                    Some(((probe.file_size as f64 * 8.0 / dur) / 1000.0) as u32);
                            }
                        }
                    }
                }
                // VORBIS_COMMENT
                4 => parse_vorbis_comment(&body, &mut out),
                // PICTURE
                6 if out.cover_art.is_none() => {
                    out.cover_art = parse_flac_picture(&body);
                }
                _ => {}
            }
        }

        if is_last {
            break;
        }
    }

    Ok(out)
}

fn parse_vorbis_comment(data: &[u8], out: &mut ParsedAudio) {
    if data.len() < 4 {
        return;
    }
    let vendor_len = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let mut pos = 4usize.saturating_add(vendor_len);
    if pos + 4 > data.len() {
        return;
    }
    let count = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
    pos += 4;
    for _ in 0..count.min(128) {
        if pos + 4 > data.len() {
            break;
        }
        let len =
            u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        if pos + len > data.len() {
            break;
        }
        if let Ok(entry) = std::str::from_utf8(&data[pos..pos + len])
            && let Some((key, val)) = entry.split_once('=')
        {
            let value = val.trim().to_string();
            if !value.is_empty() {
                match key.to_ascii_uppercase().as_str() {
                    "TITLE" => out.title = Some(value),
                    "ARTIST" => out.artist = Some(value),
                    "ALBUM" => out.album = Some(value),
                    _ => {}
                }
            }
        }
        pos += len;
    }
}

fn parse_flac_picture(data: &[u8]) -> Option<(ImageFormatKind, Vec<u8>)> {
    if data.len() < 32 {
        return None;
    }
    let mime_len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let mut pos = 8usize.checked_add(mime_len)?;
    if pos + 4 > data.len() {
        return None;
    }
    let mime = std::str::from_utf8(&data[8..8 + mime_len]).unwrap_or("");
    let desc_len =
        u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
    pos = pos.checked_add(4 + desc_len + 16)?;
    if pos + 4 > data.len() {
        return None;
    }
    let img_len =
        u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
    pos += 4;
    if pos + img_len > data.len() || img_len == 0 {
        return None;
    }
    let bytes = data[pos..pos + img_len].to_vec();
    let kind = detect_cover_format(mime, &bytes)?;
    Some((kind, bytes))
}

fn parse_mp3(probe: &FileProbe) -> Result<ParsedAudio> {
    let mut out = ParsedAudio {
        format: "MP3 Audio".to_string(),
        ..Default::default()
    };

    let mut file = File::open(&probe.path)
        .with_context(|| format!("failed to open MP3: {}", probe.path.display()))?;
    let mut hdr = [0u8; 10];
    let mut audio_start: u64 = 0;

    if file.read_exact(&mut hdr).is_ok() && &hdr[0..3] == b"ID3" {
        let major_ver = hdr[3];
        let tag_size = decode_synchsafe(&hdr[6..10]);
        audio_start = 10 + tag_size as u64;
        if tag_size <= MAX_TAG_SCAN_BYTES {
            let mut tag_buf = vec![0u8; tag_size];
            if file.read_exact(&mut tag_buf).is_ok() {
                parse_id3v2_frames(&tag_buf, major_ver, &mut out);
            }
        }
    }

    // Probe first MPEG Layer III frame header for bitrate, sample rate, and channels.
    if file.seek(SeekFrom::Start(audio_start)).is_ok() {
        let mut scan = [0u8; 4096];
        let n = file.read(&mut scan).unwrap_or(0);
        if let Some((sr, br, ch)) = find_mp3_frame_info(&scan[..n]) {
            out.sample_rate = Some(sr);
            out.bitrate_kbps = Some(br);
            out.channels = Some(ch);
            let audio_bytes = probe.file_size.saturating_sub(audio_start);
            if br > 0 && audio_bytes > 0 {
                out.duration_secs = Some((audio_bytes as f64 * 8.0) / (f64::from(br) * 1000.0));
            }
        }
    }

    Ok(out)
}

fn decode_synchsafe(bytes: &[u8]) -> usize {
    ((bytes[0] as usize & 0x7F) << 21)
        | ((bytes[1] as usize & 0x7F) << 14)
        | ((bytes[2] as usize & 0x7F) << 7)
        | (bytes[3] as usize & 0x7F)
}

fn parse_id3v2_frames(data: &[u8], major_ver: u8, out: &mut ParsedAudio) {
    if major_ver < 3 {
        return;
    }
    let mut pos = 0usize;
    while pos + 10 <= data.len() {
        let frame_id = &data[pos..pos + 4];
        if frame_id == [0, 0, 0, 0] {
            break;
        }
        let size = if major_ver >= 4 {
            decode_synchsafe(&data[pos + 4..pos + 8])
        } else {
            u32::from_be_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
                as usize
        };
        pos += 10;
        if size == 0 || pos + size > data.len() {
            break;
        }
        let body = &data[pos..pos + size];
        match frame_id {
            b"TIT2" => out.title = decode_id3_text(body),
            b"TPE1" => out.artist = decode_id3_text(body),
            b"TALB" => out.album = decode_id3_text(body),
            b"APIC" if out.cover_art.is_none() => {
                out.cover_art = decode_id3_apic(body);
            }
            _ => {}
        }
        pos += size;
    }
}

fn decode_id3_text(body: &[u8]) -> Option<String> {
    if body.len() < 2 {
        return None;
    }
    let enc = body[0];
    let raw = &body[1..];
    let decoded = match enc {
        0 => raw.iter().map(|&b| b as char).collect::<String>(),
        1 | 2 => {
            let (le, slice) = if raw.starts_with(&[0xFF, 0xFE]) {
                (true, &raw[2..])
            } else if raw.starts_with(&[0xFE, 0xFF]) {
                (false, &raw[2..])
            } else {
                (enc == 1, raw)
            };
            let u16s: Vec<u16> = slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[b0, b1]| {
                    if le {
                        u16::from_le_bytes([b0, b1])
                    } else {
                        u16::from_be_bytes([b0, b1])
                    }
                })
                .collect();
            String::from_utf16_lossy(&u16s)
        }
        3 => String::from_utf8_lossy(raw).into_owned(),
        _ => return None,
    };
    let clean = decoded.trim_matches('\0').trim().to_string();
    (!clean.is_empty()).then_some(clean)
}

fn decode_id3_apic(body: &[u8]) -> Option<(ImageFormatKind, Vec<u8>)> {
    if body.len() < 8 {
        return None;
    }
    let enc = body[0];
    let mime_end = body[1..].iter().position(|&b| b == 0)? + 1;
    let mime = std::str::from_utf8(&body[1..mime_end]).unwrap_or("");
    let desc_start = mime_end + 2; // skip NUL + picture type byte
    if desc_start >= body.len() {
        return None;
    }
    let img_start = if enc == 1 || enc == 2 {
        let mut i = desc_start;
        while i + 1 < body.len() {
            if body[i] == 0 && body[i + 1] == 0 {
                i += 2;
                break;
            }
            i += 2;
        }
        i
    } else {
        body[desc_start..].iter().position(|&b| b == 0)? + desc_start + 1
    };
    if img_start >= body.len() {
        return None;
    }
    let bytes = body[img_start..].to_vec();
    let kind = detect_cover_format(mime, &bytes)?;
    Some((kind, bytes))
}

fn detect_cover_format(mime: &str, bytes: &[u8]) -> Option<ImageFormatKind> {
    if bytes.starts_with(b"\x89PNG") || mime.contains("png") {
        Some(ImageFormatKind::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || mime.contains("jpeg")
        || mime.contains("jpg")
    {
        Some(ImageFormatKind::Jpeg)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(ImageFormatKind::Webp)
    } else {
        None
    }
}

fn find_mp3_frame_info(buf: &[u8]) -> Option<(u32, u32, u16)> {
    const BITRATES_V1_L3: [u32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const RATES_V1: [u32; 4] = [44100, 48000, 32000, 0];

    for win in buf.windows(4) {
        if win[0] == 0xFF && (win[1] & 0xE0) == 0xE0 {
            let version = (win[1] >> 3) & 0x03;
            let layer = (win[1] >> 1) & 0x03;
            if version == 3 && layer == 1 {
                let br_idx = ((win[2] >> 4) & 0x0F) as usize;
                let sr_idx = ((win[2] >> 2) & 0x03) as usize;
                let mode = (win[3] >> 6) & 0x03;
                let br = BITRATES_V1_L3[br_idx];
                let sr = RATES_V1[sr_idx];
                if br > 0 && sr > 0 {
                    let ch = if mode == 3 { 1 } else { 2 };
                    return Some((sr, br, ch));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parses_wav_metadata_and_generates_waveform() {
        let path = std::env::temp_dir().join(format!("glimpse-test-{}.wav", std::process::id()));
        let sample_rate: u32 = 8000;
        let samples = 4000usize; // 0.5s mono 16-bit PCM
        let data_bytes = (samples * 2) as u32;

        let mut f = File::create(&path).unwrap();
        f.write_all(b"RIFF").unwrap();
        f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
        f.write_all(b"WAVE").unwrap();
        f.write_all(b"fmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
        f.write_all(&1u16.to_le_bytes()).unwrap(); // mono
        f.write_all(&sample_rate.to_le_bytes()).unwrap();
        f.write_all(&(sample_rate * 2).to_le_bytes()).unwrap();
        f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&data_bytes.to_le_bytes()).unwrap();
        for i in 0..samples {
            let v: i16 = if (i / 100) % 2 == 0 { 16000 } else { -16000 };
            f.write_all(&v.to_le_bytes()).unwrap();
        }
        drop(f);

        let probe = FileProbe::from_path(&path).unwrap();
        let decoder = AudioDecoder;
        assert!(decoder.can_handle(&probe));
        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        assert_eq!(doc.decoder_id, "builtin.audio");
        match doc.body {
            PreviewBody::Audio {
                sample_rate,
                channels,
                duration_secs,
                waveform,
                ..
            } => {
                assert_eq!(sample_rate, Some(8000));
                assert_eq!(channels, Some(1));
                assert!(duration_secs.is_some_and(|d| (d - 0.5).abs() < 0.05));
                assert_eq!(waveform.len(), WAVEFORM_BARS);
            }
            other => panic!("expected Audio body, got {other:?}"),
        }

        let _ = std::fs::remove_file(&path);
    }
}
