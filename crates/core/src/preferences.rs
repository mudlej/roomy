//! What the user chose for roomy as a whole, kept in a file beside the library.

use crate::error::Context;
use crate::{Result, vm};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// The key combination that hands the next shortcut to this computer, as GTK writes one
    /// (`<Control><Alt>g`). `None` is roomy's own choice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
    /// Set once the user switched off the daily look for a newer roomy.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_update_check: bool,
}

fn file(library: &Path) -> PathBuf {
    library.with_file_name("preferences.toml")
}

/// The preferences kept beside `library`. A file that is missing or cannot be read counts as no choices made.
pub fn load(library: &Path) -> Preferences {
    fs::read_to_string(file(library)).ok().and_then(|text| toml::from_str(&text).ok()).unwrap_or_default()
}

pub fn save(library: &Path, preferences: &Preferences) -> Result<()> {
    let file = file(library);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).context(format!("cannot create {}", parent.display()))?;
    }
    let text = toml::to_string(preferences).expect("preferences always serialize");
    vm::write_atomically(&file, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_kept_beside_the_library_and_a_missing_file_means_none() {
        let dir = crate::test_support::TempDir::new("preferences");
        let library = dir.join("roomy/library.toml");
        assert_eq!(load(&library), Preferences::default());
        let chosen = Preferences { host_key: Some("<Control><Alt>h".to_owned()), no_update_check: true };
        save(&library, &chosen).unwrap();
        assert_eq!(load(&library), chosen);
        assert!(dir.join("roomy/preferences.toml").is_file());
    }
}
