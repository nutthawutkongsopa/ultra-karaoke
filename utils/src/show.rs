//! Progress of a long job on stderr: one line that changes in a terminal, a few plain lines in a log.

use std::io::IsTerminal;
use std::sync::Mutex;

pub fn show(label: &str, done: f32) {
    if std::io::stderr().is_terminal() {
        eprint!("\r{label} {:3.0}%   ", done * 100.0);
        return;
    }
    static LAST: Mutex<(String, u32)> = Mutex::new((String::new(), 0));
    let quarter = (done * 4.0) as u32;
    let mut last = LAST.lock().unwrap();
    if last.0 != label || last.1 != quarter {
        eprintln!("{label} {:.0}%", done * 100.0);
        *last = (label.into(), quarter);
    }
}
