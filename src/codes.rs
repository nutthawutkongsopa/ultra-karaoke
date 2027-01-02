//! Song codes, typed or numbered from a template such as `YT######`. Shared by the player and Utils.

use rusqlite::Connection;
use std::collections::HashSet;

/// A song code becomes a file name: no separators or characters Windows refuses.
pub fn valid_code(code: &str) -> bool {
    !code.is_empty() && !code.starts_with('.') && code.trim() == code && !code.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))
}

/// A code template such as `YT######`: the text before the number, its digits, the text after.
/// `None` unless it has exactly one run of up to 9 `#` and gives usable codes.
pub fn parse(template: &str) -> Option<(&str, usize, &str)> {
    let template = template.trim();
    let (a, b) = (template.find('#')?, template.rfind('#')? + 1);
    let one_run = template[a..b].bytes().all(|c| c == b'#') && b - a <= 9;
    (one_run && valid_code(&template.replace('#', "0"))).then_some((&template[..a], b - a, &template[b..]))
}

/// The free codes of a template, counting from 1.
pub struct Codes<'a> {
    parts: (&'a str, usize, &'a str),
    used: HashSet<u64>,
    n: u64,
}

impl<'a> Codes<'a> {
    /// `avoid`: codes (in lower case) taken by songs not in the library yet. `None` if the template cannot be used.
    pub fn new(db: &Connection, template: &'a str, avoid: &HashSet<String>) -> Option<Self> {
        let (pre, digits, post) = parse(template)?;
        let (low_pre, low_post) = (pre.to_lowercase(), post.to_lowercase());
        let number = |code: &str| -> Option<u64> {
            let code = code.to_lowercase();
            let n = code.strip_prefix(&low_pre)?.strip_suffix(&low_post)?;
            // past the last number of the template a code has a digit more, but never a zero in front: 0446 is not 446
            let written = n.len() == digits || n.len() > digits && !n.starts_with('0');
            n.parse().ok().filter(|_| written && n.bytes().all(|c| c.is_ascii_digit()))
        };
        let like = format!("{pre}%{post}");
        let used = db
            .prepare_cached("SELECT code FROM songs WHERE code LIKE ?")
            .and_then(|mut st| st.query_map([like], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default();
        Some(Codes { parts: (pre, digits, post), used: used.iter().chain(avoid).filter_map(|c| number(c)).collect(), n: 1 })
    }

    /// The next code nobody has, for which `free` holds too.
    pub fn next(&mut self, free: impl Fn(&str) -> bool) -> String {
        let (pre, digits, post) = self.parts;
        loop {
            let n = self.n;
            self.n += 1;
            let code = format!("{pre}{n:0digits$}{post}");
            if !self.used.contains(&n) && free(&code) {
                return code;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_numbers() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE songs (code TEXT); INSERT INTO songs VALUES ('YT1'), ('yt3'), ('YT05'), ('YT10'), ('YTx');").unwrap();
        let mut codes = Codes::new(&db, "YT#", &HashSet::from(["yt4".into()])).unwrap();
        // taken: 1 and 3 in the library, 4 by another song, 10 past the template; `05` is not 5
        let got: Vec<_> = (0..7).map(|_| codes.next(|c| c != "YT6")).collect();
        assert_eq!(got, ["YT2", "YT5", "YT7", "YT8", "YT9", "YT11", "YT12"]);
        assert!(Codes::new(&db, "YT", &HashSet::new()).is_none() && Codes::new(&db, "#a#", &HashSet::new()).is_none());
    }
}
