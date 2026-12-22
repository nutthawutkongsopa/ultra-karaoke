//! Thai word splitting with the DeepCut CNN. Words are marked with `|`, as typed by hand.

use crate::models::{self, Progress};
use ort::session::Session;
use ort::value::Tensor;

/// DeepCut's character table; index = model input. Unknown characters are 80.
const CHARS: &str = "\n !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_abcdefghijklmn\u{1}opqrstuvwxyz}~กขฃคฅฆงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรฤลวศษสหฬอฮฯะัาำิีึืฺุูเแโใไๅๆ็่้๊๋์ํ๐๑๒๓๔๕๖๗๘๙‘’\u{feff}";
const UNKNOWN: f32 = 80.0;

/// DeepCut's character classes, numbered in the order it sorts their names.
fn kind(c: char) -> f32 {
    let in_ = |s: &str| s.contains(c);
    (match c {
        'A'..='Z' => 0,                                             // b_e
        _ if in_("กขฃคฆงจชซญฎฏฐฑฒณดตถทธนบปพฟภมยรลวศษสฬอ") => 1,      // c
        _ if c.is_ascii_digit() || ('๑'..='๙').contains(&c) => 2,   // d
        _ if in_("ฅฉผฟฌหฮ") => 3,                                   // n
        ' ' => 5,                                                   // p
        '"' | '\'' | '‘' | '’' => 6,                                // q
        _ if in_("์ๆฯ.") => 7,                                       // s
        'a'..='z' => 8,                                             // s_e
        _ if in_("่้๊๋") => 9,                                        // t
        _ if in_("ะาำิีืึุู") => 10,                                    // v
        _ if in_("เแโใไ") => 11,                                     // w
        _ => 4,                                                     // o
    }) as f32
}

fn code(c: char) -> f32 {
    CHARS.chars().position(|x| x == c).map_or(UNKNOWN, |i| i as f32)
}

fn is_thai(c: char) -> bool {
    ('\u{e01}'..='\u{e5b}').contains(&c)
}

pub struct Splitter(Session);

impl Splitter {
    pub fn new(progress: Progress) -> Result<Self, String> {
        Ok(Splitter(models::session(&models::DEEPCUT, progress)?))
    }

    /// Words of a run without spaces.
    fn words(&mut self, text: &str) -> Result<Vec<String>, String> {
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            return Ok(Vec::new());
        }
        const N: usize = 21;
        let at = |i: isize| usize::try_from(i).ok().and_then(|i| chars.get(i)).copied().unwrap_or(' ');
        let (mut x_char, mut x_type) = (Vec::new(), Vec::new());
        for i in 0..chars.len() as isize {
            // the next ten, then the previous ten (nearest first), then the character itself
            for c in (1..=10).map(|d| at(i + d)).chain((1..=10).map(|d| at(i - d))).chain([at(i)]) {
                x_char.push(code(c));
                x_type.push(kind(c));
            }
        }
        let shape = [chars.len(), N];
        let a = Tensor::from_array((shape, x_char)).map_err(|e| e.to_string())?;
        let b = Tensor::from_array((shape, x_type)).map_err(|e| e.to_string())?;
        let out = self.0.run(ort::inputs!["input_1" => a, "input_2" => b]).map_err(|e| e.to_string())?;
        let (_, starts) = out["dense_13"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        let mut words = vec![String::new()];
        for (i, c) in chars.iter().enumerate() {
            if i > 0 && starts[i] > 0.5 {
                words.push(String::new());
            }
            words.last_mut().expect("never empty").push(*c);
        }
        Ok(words)
    }

    /// Mark word boundaries with `|`. Lines that already have one were split by hand and are kept.
    pub fn split(&mut self, text: &str) -> Result<String, String> {
        let mut out = Vec::new();
        for line in text.lines() {
            if line.contains('|') {
                out.push(line.to_string());
                continue;
            }
            let mut parts = Vec::new();
            for run in line.split(' ') {
                // the model only knows Thai: it cuts English words apart
                if run.chars().any(is_thai) {
                    parts.push(self.words(run)?.join("|"));
                } else {
                    parts.push(run.to_string());
                }
            }
            out.push(parts.join(" "));
        }
        Ok(out.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_matches_deepcut() {
        assert_eq!(CHARS.chars().count(), 178);
        assert_eq!((code('\n'), code('o'), code('ก'), code('\u{feff}'), code('é')), (0.0, 80.0, 94.0, 177.0, 80.0));
        assert_eq!((kind('ก'), kind('เ'), kind('่'), kind('ั'), kind(' ')), (1.0, 11.0, 9.0, 4.0, 5.0));
    }
}
