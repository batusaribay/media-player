use std::io::{self, Write};

pub struct Reporter {
    json: bool,
}

impl Reporter {
    pub fn new(json: bool) -> Self {
        Self { json }
    }

    pub fn is_json(&self) -> bool {
        self.json
    }

    pub fn emit(&self, value: serde_json::Value) {
        if self.json {
            line(value.to_string());
        }
    }

    pub fn note(&self, text: &str) {
        if !self.json {
            eprintln!("{}", clean_line(text));
        }
    }
}

/// Write one line to stdout. A closed pipe means the reader is done, so it is
/// not an error; it ends the command quietly instead of panicking in `println!`.
pub fn line(text: impl AsRef<str>) {
    write(text.as_ref().as_bytes(), true);
}

pub fn raw(text: &str) {
    write(text.as_bytes(), false);
}

fn write(bytes: &[u8], newline: bool) {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let result = out
        .write_all(bytes)
        .and_then(|()| {
            if newline {
                out.write_all(b"\n")
            } else {
                Ok(())
            }
        })
        .and_then(|()| out.flush());
    match result {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => std::process::exit(0),
        Err(error) => {
            eprintln!("music-player: could not write output: {error}");
            std::process::exit(1);
        }
    }
}

pub fn clean_line(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

pub fn format_duration(ms: u64) -> String {
    let total = ms / 1000;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_short_and_long_durations() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(201_000), "3:21");
        assert_eq!(format_duration(3_723_000), "1:02:03");
    }

    #[test]
    fn removes_terminal_controls_from_single_line_output() {
        assert_eq!(clean_line("safe\u{1b}[31m\nred"), "safe [31m red");
    }
}
