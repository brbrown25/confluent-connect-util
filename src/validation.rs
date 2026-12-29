//! Shared validation results and helpers.

/// Problems found in one connector configuration.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// The connector would be rejected or would not work.
    pub errors: Vec<String>,
    /// Suspicious, or something this tool could not check.
    pub warnings: Vec<String>,
}

impl Report {
    pub fn error(&mut self, message: impl Into<String>) {
        self.errors.push(message.into());
    }

    pub fn warning(&mut self, message: impl Into<String>) {
        self.warnings.push(message.into());
    }

    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Whether a value was written by `generate` for the user to replace.
pub fn is_placeholder(value: &str) -> bool {
    value.contains("<REPLACE_WITH_")
}

/// Whether a value is only known at apply/run time: a Terraform reference, or a Kafka Connect
/// config provider such as `${file:/secrets:password}`. Such values count as present but their
/// content cannot be checked.
pub fn is_unresolved(value: &str) -> bool {
    value.contains("${")
}

/// Escapes control characters and bidirectional overrides so file content cannot drive the terminal.
pub fn escape_control_chars(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        let unsafe_char = character.is_control()
            || matches!(
                character,
                '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            );
        if unsafe_char {
            for escaped_char in character.escape_default() {
                escaped.push(escaped_char);
            }
        } else {
            escaped.push(character);
        }
    }
    escaped
}
