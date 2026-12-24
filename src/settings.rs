//! Optional settings in `dikt.toml`. Unknown keys are ignored.

use std::fs;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::store::{MARKER, Store};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub search: SearchSettings,
    pub docs: DocsSettings,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct SearchSettings {
    /// Use the local model to search by meaning (when it is installed).
    pub semantic: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DocsSettings {
    /// Include `reports/` in `dikt search --in docs`.
    pub reports: bool,
}

impl Default for SearchSettings {
    fn default() -> Self {
        SearchSettings { semantic: true }
    }
}

impl Settings {
    pub fn load(store: &Store) -> Result<Self> {
        match fs::read_to_string(store.root.join(MARKER)) {
            Ok(text) => toml::from_str(&text).map_err(|error| Error(format!("{MARKER}: {error}"))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(error) => Err(Error(format!("{MARKER}: {error}"))),
        }
    }
}
