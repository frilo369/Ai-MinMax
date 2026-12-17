use crate::error::AppResult;
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetKind {
    FiveHour,
    Weekly,
}

static ACTIVE_WAV_BUFFER: OnceLock<Mutex<Option<Vec<u8>>>> = OnceLock::new();

fn active_wav_slot() -> &'static Mutex<Option<Vec<u8>>> {
    ACTIVE_WAV_BUFFER.get_or_init(|| Mutex::new(None))
}

const SAMPLE_RATE: u32 = 48_000;

struct NoteSpec {
    start_s: f32,
    duration_s: f32,
    freq_hz: f32,
    gain: f32,
    harmonics: &'static [(f32, f32)], // (multiple, relative_amp)
}

/// Synthesize a smooth 48 kHz 16-bit stereo PCM WAV buffer.
pub fn synthesize_cue(kind: ResetKind, volume: f64) -> Vec<u8> {
    let vol = volume.clamp(0.0, 1.0) as f32;

    let (total_s, notes): (f32, &[NoteSpec]) = match kind {
        // 5-Hour Reset: "Pulse Chime" — crisp ascending two-note crystalline chime (A5 -> E6)
        ResetKind::FiveHour => (
            0.85,
            &[
                NoteSpec {
                    start_s: 0.0,
                    duration_s: 0.42,
                    freq_hz: 880.0, // A5
                    gain: 0.44,
                    harmonics: &[(1.0, 1.0), (2.0, 0.28), (3.0, 0.08)],
                },
                NoteSpec {
                    start_s: 0.14,
                    duration_s: 0.68,
                    freq_hz: 1318.51, // E6
                    gain: 0.48,
                    harmonics: &[(1.0, 1.0), (2.0, 0.24), (3.0, 0.07)],
                },
            ],
        ),
        // Weekly Reset: "Grand Bell" — warm resonant 4-note carillon chord (C5 -> E5 -> G5 -> C6 + C4 octave anchor)
        ResetKind::Weekly => (
            2.10,
            &[
                NoteSpec {
                    start_s: 0.0,
                    duration_s: 1.75,
                    freq_hz: 261.63, // C4 soft anchor
                    gain: 0.22,
                    harmonics: &[(1.0, 1.0), (2.0, 0.35)],
                },
                NoteSpec {
                    start_s: 0.0,
                    duration_s: 1.50,
                    freq_hz: 523.25, // C5
                    gain: 0.34,
                    harmonics: &[(1.0, 1.0), (2.0, 0.30), (3.0, 0.10)],
                },
                NoteSpec {
                    start_s: 0.16,
                    duration_s: 1.50,
                    freq_hz: 659.25, // E5
                    gain: 0.32,
                    harmonics: &[(1.0, 1.0), (2.0, 0.25), (3.0, 0.08)],
                },
                NoteSpec {
                    start_s: 0.32,
                    duration_s: 1.55,
                    freq_hz: 783.99, // G5
                    gain: 0.32,
                    harmonics: &[(1.0, 1.0), (2.0, 0.25), (3.0, 0.08)],
                },
                NoteSpec {
                    start_s: 0.48,
                    duration_s: 1.60,
                    freq_hz: 1046.50, // C6
                    gain: 0.38,
                    harmonics: &[(1.0, 1.0), (2.0, 0.22), (3.0, 0.06)],
                },
            ],
        ),
    };

    let num_frames = (total_s * SAMPLE_RATE as f32).ceil() as usize;
    let mut mix = vec![0.0_f32; num_frames * 2];

    for (idx, note) in notes.iter().enumerate() {
        let start_frame = (note.start_s * SAMPLE_RATE as f32) as usize;
        let len_frames = (note.duration_s * SAMPLE_RATE as f32) as usize;
        // Subtle stereo spread across chord notes for warmth
        let pan = ((idx as f32) - (notes.len().saturating_sub(1) as f32) * 0.5) * 0.12;
        let l_gain = (1.0 - pan).clamp(0.65, 1.15);
        let r_gain = (1.0 + pan).clamp(0.65, 1.15);

        for i in 0..len_frames {
            let frame = start_frame + i;
            if frame >= num_frames {
                break;
            }
            let t = i as f32 / SAMPLE_RATE as f32;
            let attack = (t / 0.008).min(1.0);
            let decay = (-t * (4.2 / note.duration_s)).exp();
            // Smooth end fade in last 25ms
            let tail_rem = note.duration_s - t;
            let tail = (tail_rem / 0.025).clamp(0.0, 1.0);
            let env = attack * decay * tail;

            let mut sample = 0.0_f32;
            for &(mult, amp) in note.harmonics {
                sample += (2.0 * PI * note.freq_hz * mult * t).sin() * amp;
            }
            sample *= note.gain * env * vol;

            mix[frame * 2] += sample * l_gain;
            mix[frame * 2 + 1] += sample * r_gain;
        }
    }

    encode_stereo_wav(&mix)
}

fn encode_stereo_wav(samples: &[f32]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = SAMPLE_RATE * 2 * 2;
    let block_align: u16 = 4;

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&2_u16.to_le_bytes()); // Stereo
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes()); // Bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        // Soft clip with tanh to avoid harsh digital clipping
        let clamped = s.tanh();
        let pcm = (clamped * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

const MAX_CUSTOM_WAV_BYTES: u64 = 10 * 1024 * 1024;

pub fn scale_pcm16_wav_volume(bytes: &mut [u8], volume: f64) {
    let vol = volume.clamp(0.0, 1.0);
    if (vol - 1.0).abs() < 0.001 || bytes.len() < 44 {
        return;
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return;
    }

    let mut pos = 12usize;
    let mut is_pcm16 = false;
    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let data_start = pos + 8;
        let data_end = data_start.saturating_add(chunk_size).min(bytes.len());

        if chunk_id == b"fmt " && data_end >= data_start + 16 {
            let audio_fmt = u16::from_le_bytes([bytes[data_start], bytes[data_start + 1]]);
            let bits = u16::from_le_bytes([bytes[data_start + 14], bytes[data_start + 15]]);
            is_pcm16 = audio_fmt == 1 && bits == 16;
        } else if chunk_id == b"data" && is_pcm16 {
            let mut i = data_start;
            while i + 1 < data_end {
                let s = i16::from_le_bytes([bytes[i], bytes[i + 1]]) as f64;
                let scaled = (s * vol).round().clamp(-32768.0, 32767.0) as i16;
                let le = scaled.to_le_bytes();
                bytes[i] = le[0];
                bytes[i + 1] = le[1];
                i += 2;
            }
            break;
        }

        // RIFF chunks are word-aligned (padded to even byte boundary)
        let advance = chunk_size.saturating_add(chunk_size & 1);
        pos = data_start.saturating_add(advance);
        if pos <= data_start {
            break;
        }
    }
}

pub fn play_reset_cue(kind: ResetKind, volume: f64, custom_wav_path: Option<&str>) -> AppResult<()> {
    if volume <= 0.01 {
        return Ok(());
    }

    let wav_bytes = if let Some(path) = custom_wav_path.filter(|p| !p.trim().is_empty()) {
        let p = Path::new(path);
        let within_cap = std::fs::metadata(p)
            .map(|m| m.len() <= MAX_CUSTOM_WAV_BYTES)
            .unwrap_or(false);
        if within_cap {
            match std::fs::read(p) {
                Ok(mut bytes)
                    if bytes.len() > 44 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" =>
                {
                    scale_pcm16_wav_volume(&mut bytes, volume);
                    bytes
                }
                _ => synthesize_cue(kind, volume),
            }
        } else {
            synthesize_cue(kind, volume)
        }
    } else {
        synthesize_cue(kind, volume)
    };

    play_wav_bytes(wav_bytes)
}

#[cfg(windows)]
fn play_wav_bytes(bytes: Vec<u8>) -> AppResult<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

    let mut slot = active_wav_slot()
        .lock()
        .map_err(|e| crate::error::AppError::Internal(format!("Audio mutex poisoned: {e}")))?;

    // Stop any currently playing async memory buffer before swapping the Vec
    unsafe {
        let _ = PlaySoundW(PCWSTR::null(), None, SND_NODEFAULT);
    }
    *slot = Some(bytes);
    if let Some(ref buf) = *slot {
        let ptr = buf.as_ptr() as *const u16;
        unsafe {
            let _ = PlaySoundW(PCWSTR(ptr), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn play_wav_bytes(_bytes: Vec<u8>) -> AppResult<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_distinct_valid_wav_cues() {
        let wav5 = synthesize_cue(ResetKind::FiveHour, 0.8);
        let wav_wk = synthesize_cue(ResetKind::Weekly, 0.8);

        assert_eq!(&wav5[0..4], b"RIFF");
        assert_eq!(&wav5[8..12], b"WAVE");
        assert_eq!(&wav_wk[0..4], b"RIFF");
        assert_eq!(&wav_wk[8..12], b"WAVE");
        assert!(wav_wk.len() > wav5.len() * 2);
        assert_ne!(wav5, wav_wk);
    }

    #[test]
    fn custom_wav_volume_scaling_works() {
        let mut wav = synthesize_cue(ResetKind::FiveHour, 1.0);
        let sample_before = i16::from_le_bytes([wav[44], wav[45]]);
        let mut peak_before = 0i32;
        for chunk in wav[44..].chunks_exact(2) {
            peak_before = peak_before.max(i16::from_le_bytes([chunk[0], chunk[1]]).abs() as i32);
        }
        assert!(peak_before > 1000);
        let _ = sample_before;

        scale_pcm16_wav_volume(&mut wav, 0.25);
        let mut peak_after = 0i32;
        for chunk in wav[44..].chunks_exact(2) {
            peak_after = peak_after.max(i16::from_le_bytes([chunk[0], chunk[1]]).abs() as i32);
        }
        assert!(peak_after < peak_before / 2);
    }
}
