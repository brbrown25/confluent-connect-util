//! Finds the files to validate.

use crate::types::Platform;
use std::io;
use std::path::{Path, PathBuf};

/// Reads standard input instead of a file.
pub const STDIN: &str = "-";

/// All files below `dir` that can contain connectors, in a stable order. Hidden directories, such
/// as `.terraform`, and links to directories are left out.
pub fn find(dir: &Path, platform: Platform) -> io::Result<Vec<PathBuf>> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    let mut files = Vec::new();
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let kind = entry.file_type()?;
        if name.starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            files.extend(find(&entry.path(), platform)?);
        } else if has_right_extension(&name, platform) {
            files.push(entry.path());
        }
    }
    Ok(files)
}

fn has_right_extension(name: &str, platform: Platform) -> bool {
    let terraform_json = is_terraform_json(name);
    match platform {
        Platform::Cloud => name.ends_with(".tf") || terraform_json,
        Platform::Oss => name.ends_with(".json") && !terraform_json,
    }
}

pub fn is_terraform_json(name: &str) -> bool {
    name.ends_with(".tf.json")
}

/// Whether a file found in a directory is about connectors at all. Most are not, and those must
/// not be reported.
pub fn mentions_connectors(content: &str, platform: Platform) -> bool {
    match platform {
        Platform::Cloud => {
            content.contains("confluent_connector") || content.contains("config_nonsensitive")
        }
        Platform::Oss => content.contains("\"connector.class\""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_files_for_the_platform_and_skips_hidden_directories() {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            "b.tf",
            "a/c.tf.json",
            "a/d.json",
            ".terraform/x.tf",
            "e.txt",
        ] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let names = |platform| -> Vec<String> {
            find(dir.path(), platform)
                .unwrap()
                .iter()
                .map(|path| {
                    let path = path.strip_prefix(dir.path()).unwrap();
                    path.to_string_lossy().replace('\\', "/")
                })
                .collect()
        };
        assert_eq!(names(Platform::Cloud), ["a/c.tf.json", "b.tf"]);
        assert_eq!(names(Platform::Oss), ["a/d.json"]);
    }
}
