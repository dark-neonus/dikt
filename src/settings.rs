//! Optional settings in `dikt.toml`. Unknown keys are ignored.

use std::fs;

use serde::Deserialize;

use crate::bail;
use crate::error::{Error, Result};
use crate::store::{MARKER, Store};
use crate::threads::MOST;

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
    /// Processor threads to use. Default: half of the logical cores.
    pub threads: Option<u16>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DocsSettings {
    /// Include `reports/` in `dikt search --in docs`.
    pub reports: bool,
}

impl Default for SearchSettings {
    fn default() -> Self {
        SearchSettings {
            semantic: true,
            threads: None,
        }
    }
}

impl Settings {
    pub fn load(store: &Store) -> Result<Self> {
        let settings: Settings = match fs::read_to_string(store.root.join(MARKER)) {
            Ok(text) => {
                toml::from_str(&text).map_err(|error| Error(format!("{MARKER}: {error}")))?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(error) => return Err(Error(format!("{MARKER}: {error}"))),
        };
        if let Some(threads) = settings.search.threads
            && !(1..=MOST).contains(&threads)
        {
            bail!("{MARKER}: threads must be from 1 to {MOST}, not {threads}");
        }
        Ok(settings)
    }
}
