//! Forced alignment: when each lyric word is sung, from the Omnilingual ASR CTC model.

use crate::models::{self, Progress};
use ort::value::Tensor;
use std::collections::HashMap;

const RATE: usize = 16_000;
/// The model emits one frame per 320 samples.
const FRAME: usize = 320;
pub const FRAME_SECS: f64 = FRAME as f64 / RATE as f64;
const BLANK: usize = 0;

/// (start, end) seconds of every word in `words`, from 16 kHz mono vocals.
pub fn align(vocals: &[f32], words: &[String], progress: Progress) -> Result<Vec<(f64, f64)>, String> {
    let vocab_path = models::ensure(&models::OMNI_TOKENS, progress)?;
    let vocab: HashMap<char, usize> = std::fs::read_to_string(vocab_path)
        .map_err(|e| e.to_string())?
        .lines()
        .filter_map(|l| {
            let (tok, id) = l.rsplit_once(' ')?;
            let mut chars = tok.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None; // multi-character tokens are never lyric letters
            }
            Some((c, id.parse().ok()?))
        })
        .collect();
    // characters the model does not know (digits...) are left to their neighbours
    let mut tokens = Vec::new();
    let mut owner = Vec::new();
    for (w, word) in heard(words).iter().enumerate() {
        for c in word.chars().flat_map(char::to_lowercase) {
            if let Some(&id) = vocab.get(&c) {
                tokens.push(id);
                owner.push(w);
            }
        }
    }
    if tokens.is_empty() {
        return Err("ไม่มีตัวอักษรที่โมเดลอ่านได้ในเนื้อเพลง".into());
    }
    let mut ids = vec![BLANK];
    ids.extend(&tokens);
    ids.sort_unstable();
    ids.dedup();
    let column: HashMap<usize, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();

    let mut session = models::session(&models::OMNI, progress)?;
    // log-probabilities of just the needed tokens, frame by frame
    let mut emit: Vec<f32> = Vec::new();
    let (core, context) = (18 * RATE, 2 * RATE);
    let chunks = vocals.len().div_ceil(core);
    for k in 0..chunks {
        progress("กำลังจับเวลาคำ", k as f32 / chunks as f32);
        let from = (k * core).saturating_sub(context);
        let to = ((k + 1) * core + context).min(vocals.len());
        let mut x = vocals[from..to].to_vec();
        x.resize(x.len().max(RATE), 0.0);
        let mean = x.iter().sum::<f32>() / x.len() as f32;
        let std = (x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / x.len() as f32).sqrt().max(1e-5);
        x.iter_mut().for_each(|v| *v = (*v - mean) / std);
        let tensor = Tensor::from_array(([1, x.len()], x)).map_err(|e| e.to_string())?;
        let out = session.run(ort::inputs!["x" => tensor]).map_err(|e| e.to_string())?;
        let (shape, logits) = out["logits"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        let (frames, size) = (shape[1] as usize, shape[2] as usize);
        let first = (k * core - from) / FRAME;
        let want = (core.min(vocals.len() - k * core)) / FRAME;
        for t in 0..want {
            let row = &logits[(first + t).min(frames - 1) * size..][..size];
            let max = row.iter().copied().fold(f32::MIN, f32::max);
            let log_sum = max + row.iter().map(|v| (v - max).exp()).sum::<f32>().ln();
            emit.extend(ids.iter().map(|&id| row[id] - log_sum));
        }
    }

    progress("กำลังจัดเรียงคำ", 1.0);
    let cols: Vec<usize> = tokens.iter().map(|t| column[t]).collect();
    let spans = viterbi(&emit, ids.len(), column[&BLANK], &cols)?;
    let mut out: Vec<Option<(f64, f64)>> = vec![None; words.len()];
    for (&w, (a, b)) in owner.iter().zip(spans) {
        let (a, b) = (a as f64 * FRAME_SECS, (b + 1) as f64 * FRAME_SECS);
        out[w] = Some(out[w].map_or((a, b), |(s, _)| (s, b)));
    }
    let mut last = 0.0;
    Ok(out
        .into_iter()
        .map(|span| {
            let span = span.unwrap_or((last, last));
            last = span.1;
            span
        })
        .collect())
}

/// The words as they are sung: ๆ says what is before it once more.
fn heard(words: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    for w in words {
        let own = w.trim_end_matches('ๆ');
        let said = if own.is_empty() { out.last().cloned().unwrap_or_default() } else { own.repeat(if own.len() < w.len() { 2 } else { 1 }) };
        out.push(said);
    }
    out
}

/// Best CTC path through `emit` (`frames × width` log-probabilities) spelling `tokens`;
/// returns each token's (first, last) frame.
fn viterbi(emit: &[f32], width: usize, blank: usize, tokens: &[usize]) -> Result<Vec<(usize, usize)>, String> {
    let frames = emit.len() / width;
    let states = 2 * tokens.len() + 1;
    if frames < tokens.len() * 2 {
        return Err("เสียงสั้นเกินไปสำหรับเนื้อเพลงนี้".into());
    }
    let label = |s: usize| if s.is_multiple_of(2) { blank } else { tokens[s / 2] };
    let mut back = vec![0u8; frames * states];
    let mut score = vec![f32::NEG_INFINITY; states];
    score[0] = emit[blank];
    score[1] = emit[label(1)];
    for t in 1..frames {
        // high states first, so score[s-1] and score[s-2] still hold the previous frame
        for s in (0..states).rev() {
            let (mut best, mut step) = (score[s], 0u8);
            if s >= 1 && score[s - 1] > best {
                (best, step) = (score[s - 1], 1);
            }
            // skip the blank between two different tokens
            if s >= 3 && s % 2 == 1 && label(s) != label(s - 2) && score[s - 2] > best {
                (best, step) = (score[s - 2], 2);
            }
            score[s] = best + emit[t * width + label(s)];
            back[t * states + s] = step;
        }
    }
    let mut s = if score[states - 1] >= score[states - 2] { states - 1 } else { states - 2 };
    let mut spans = vec![(usize::MAX, 0); tokens.len()];
    for t in (0..frames).rev() {
        if s % 2 == 1 {
            let span = &mut spans[s / 2];
            if span.0 == usize::MAX {
                span.1 = t;
            }
            span.0 = t;
        }
        s -= back[t * states + s] as usize;
    }
    Ok(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mai_yamok_repeats() {
        let words = ["จริง", "ๆ", "มากๆ", "นะ"].map(String::from);
        assert_eq!(heard(&words), ["จริง", "จริง", "มากมาก", "นะ"]);
    }


    #[test]
    fn viterbi_finds_the_tokens() {
        // width 3: blank, a, b. Frames: _ a a _ b b b _ (then a repeated token needs a blank)
        let frames = [0, 1, 1, 0, 2, 2, 2, 0, 2, 0];
        let emit: Vec<f32> = frames.iter().flat_map(|&hot| (0..3).map(move |i| if i == hot { -0.01 } else { -9.0 })).collect();
        assert_eq!(viterbi(&emit, 3, 0, &[1, 2, 2]).unwrap(), [(1, 2), (4, 6), (8, 8)]);
        assert!(viterbi(&emit, 3, 0, &[1; 8]).is_err());
    }
}
