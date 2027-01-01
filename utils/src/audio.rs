//! Decode, encode and remux through the ffmpeg command line tool.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

fn ffmpeg() -> Command {
    let mut c = Command::new("ffmpeg");
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]);
    c
}

fn run(mut c: Command) -> Result<(), String> {
    let out = c.output().map_err(|e| format!("เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน): {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("ffmpeg: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

/// The first audio stream of `path` as interleaved f32.
pub fn decode(path: &Path, rate: u32, channels: u16) -> Result<Vec<f32>, String> {
    decode_part(path, rate, channels, None)
}

/// As `decode`; `part`: only from this second on, and for so many.
pub fn decode_part(path: &Path, rate: u32, channels: u16, part: Option<(f64, f64)>) -> Result<Vec<f32>, String> {
    let mut c = ffmpeg();
    if let Some((from, secs)) = part {
        c.args(["-ss", &format!("{from:.3}"), "-t", &format!("{secs:.3}")]);
    }
    c.arg("-i").arg(path).args(["-map", "0:a:0", "-f", "f32le", "-ar", &rate.to_string(), "-ac", &channels.to_string(), "-"]);
    let out = c.output().map_err(|e| format!("เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน): {e}"))?;
    if !out.status.success() {
        return Err(format!("ffmpeg: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(out.stdout.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect())
}

/// Interleaved stereo 44.1 kHz samples to `path` (format from its extension).
pub fn encode(samples: &[f32], path: &Path) -> Result<(), String> {
    let mut c = ffmpeg();
    c.args(["-f", "f32le", "-ar", "44100", "-ac", "2", "-i", "-", "-b:a", "256k"]).arg(path);
    let mut child = c.stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("ffmpeg: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("ffmpeg: no stdin")?;
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.clamp(-1.0, 1.0).to_le_bytes()).collect();
    let written = stdin.write_all(&bytes);
    drop(stdin);
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() && written.is_ok() { Ok(()) } else { Err(format!("ffmpeg: {}", err.trim())) }
}

/// The video of `video` with the sound of `audio`, both streams copied.
pub fn replace_audio(video: &Path, audio: &Path, out: &Path) -> Result<(), String> {
    let mut c = ffmpeg();
    c.arg("-i").arg(video).arg("-i").arg(audio).args(["-map", "0:v:0", "-map", "1:a:0", "-c", "copy"]).arg(out);
    run(c)
}
