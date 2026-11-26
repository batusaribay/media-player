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
            println!("{value}");
        }
    }

    pub fn note(&self, text: &str) {
        if !self.json {
            eprintln!("{}", clean_line(text));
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
