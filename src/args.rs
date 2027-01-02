//! Command lines of the sister apps: a table of commands that is both the help and the check of what was typed.

use std::collections::BTreeMap;

pub struct Command {
    /// As typed: the name first, `<needed>`, `[optional]`.
    pub usage: &'static str,
    pub about: &'static str,
    /// Options that stand alone, and those followed by a value.
    pub switches: &'static [&'static str],
    pub values: &'static [&'static str],
    /// Fewest and most words besides the options.
    pub words: (usize, usize),
}

impl Command {
    pub fn name(&self) -> &'static str {
        self.usage.split(' ').next().unwrap_or_default()
    }
}

/// What was typed after the name of a command.
#[derive(Debug, Default)]
pub struct Args {
    pub words: Vec<String>,
    options: BTreeMap<String, String>,
}

impl Args {
    pub fn on(&self, option: &str) -> bool {
        self.options.contains_key(option)
    }

    pub fn get(&self, option: &str) -> Option<&str> {
        self.options.get(option).map(String::as_str)
    }
}

/// The commands as the help shows them.
pub fn list(all: &[Command]) -> String {
    all.iter().map(|c| format!("  {}\n      {}\n", c.usage, c.about.replace('\n', "\n      "))).collect::<Vec<_>>().join("\n")
}

/// Whether help is wanted: `--help`, `help`, or `--help` behind a command.
pub fn wants_help(args: &[String]) -> bool {
    args.first().is_some_and(|a| a == "help") || args.iter().take_while(|a| *a != "--").any(|a| a == "--help" || a == "-h")
}

/// The command and its words and options; what is wrong with them, and how it is used, otherwise.
/// After `--` everything is a word.
pub fn parse<'a>(all: &'a [Command], args: &[String]) -> Result<(&'a Command, Args), String> {
    let (name, rest) = args.split_first().ok_or("no command")?;
    let command = all.iter().find(|c| c.name() == name).ok_or_else(|| format!("unknown command \"{name}\" (have: {}); see --help", all.iter().map(Command::name).collect::<Vec<_>>().join(", ")))?;
    let wrong = |what: String| format!("{what}\nusage: {}", command.usage);
    let (mut out, mut rest) = (Args::default(), rest.iter());
    while let Some(a) = rest.next() {
        if a == "--" {
            out.words.extend(rest.by_ref().cloned());
        } else if command.switches.contains(&a.as_str()) {
            out.options.insert(a.clone(), String::new());
        } else if command.values.contains(&a.as_str()) {
            let value = rest.next().ok_or_else(|| wrong(format!("{a} needs a value")))?;
            out.options.insert(a.clone(), value.clone());
        } else if a.starts_with("--") {
            return Err(wrong(format!("unknown option {a}")));
        } else {
            out.words.push(a.clone());
        }
    }
    let n = out.words.len();
    if n < command.words.0 || n > command.words.1 {
        return Err(wrong(format!("{} {n} given: {}", if n > command.words.1 { "too many words," } else { "something is missing," }, out.words.join(" | "))));
    }
    Ok((command, out))
}

/// Seconds of "83.5" or "1:23.5".
pub fn seconds(text: &str) -> Option<f64> {
    text.trim().split(':').try_fold(0.0, |sum, part| Some(sum * 60.0 + part.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)?))
}

/// Seconds of "54.3-1:23".
pub fn range(text: &str) -> Result<(f64, f64), String> {
    let ends = text.split_once('-').and_then(|(a, b)| Some((seconds(a)?, seconds(b)?)));
    ends.filter(|(a, b)| a < b).ok_or_else(|| format!("not a time range: {text} (like 54.3-83 or 0:54.3-1:23)"))
}

/// Check what a table says of itself, for the tests of the apps.
#[cfg(test)]
pub fn check(all: &[Command]) {
    for c in all {
        for o in c.switches.iter().chain(c.values) {
            assert!(c.usage.contains(o), "{}: {o} is not in the help", c.name());
        }
        for o in c.usage.split(['[', ']', ' ', '|']).filter(|w| w.starts_with("--")) {
            assert!(c.switches.contains(&o) || c.values.contains(&o), "{}: {o} is only in the help", c.name());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_options() {
        let all = [Command { usage: "cut <in> [out] [--best] [--code X]", about: "a\nb", switches: &["--best"], values: &["--code"], words: (1, 2) }];
        check(&all);
        let run = |line: &str| parse(&all, &line.split(' ').map(String::from).collect::<Vec<_>>()).map(|r| r.1);
        let a = run("cut a --code N1 b --best").unwrap();
        assert!(a.words == ["a", "b"] && a.get("--code") == Some("N1") && a.on("--best") && !a.on("--no"));
        assert_eq!(run("cut -- --best").unwrap().words, ["--best"]);
        for bad in ["nope", "cut", "cut a b c", "cut a --code", "cut a --nope"] {
            assert!(run(bad).is_err(), "{bad}");
        }
        assert!(run("cut").unwrap_err().ends_with(all[0].usage) && list(&all).contains("\n      a\n      b\n"));
        assert!(wants_help(&["cut".into(), "-h".into()]) && !wants_help(&["cut".into(), "--".into(), "-h".into()]));
    }

    #[test]
    fn times() {
        assert_eq!((seconds("1:02.5"), seconds("62.5"), seconds("x"), seconds("-1"), seconds("nan")), (Some(62.5), Some(62.5), None, None, None));
        assert_eq!(range("0:54.5-1:23"), Ok((54.5, 83.0)));
        assert!(range("9-8").is_err() && range("9").is_err() && range("9-").is_err());
    }
}
