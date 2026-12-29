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

/// Makes text from a configuration file safe to print on one line of a terminal, by escaping
/// control characters and the characters that reorder text.
pub fn printable(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let reorders = matches!(
                c,
                '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            );
            let (escaped, plain) = if c.is_control() || reorders {
                (Some(c.escape_default()), None)
            } else {
                (None, Some(c))
            };
            escaped.into_iter().flatten().chain(plain)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printable_escapes_control_and_reordering_characters() {
        assert_eq!(printable("a\u{1b}[31mb"), "a\\u{1b}[31mb");
        assert_eq!(printable("a\nb\u{202e}c\u{9b}"), "a\\nb\\u{202e}c\\u{9b}");
        assert_eq!(printable("Größe 日本 ✅ \\"), "Größe 日本 ✅ \\");
    }
}
