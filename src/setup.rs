//! Where the semantic model lives on this computer, and how it gets there.
//!
//! `dikt index setup` is the only command that uses the network.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::bail;
use crate::error::{Error, Result};
use crate::model::Model;

/// Identifies the exact weights; part of the index format.
pub const MODEL: &str = "multilingual-e5-small-q8-761b726d";
const SOURCE: &str = "https://huggingface.co/Xenova/multilingual-e5-small/resolve/761b726dd34fb83930e26aab4e9ac3899aa1fa78";

struct Asset {
    /// Path below [`SOURCE`].
    remote: &'static str,
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

const WEIGHTS: Asset = Asset {
    remote: "onnx/model_quantized.onnx",
    name: "model.onnx",
    size: 118_308_185,
    sha256: "f80102d3f2a1229f387d3c81909990d8945513e347b0eab049f7de3c6f98c193",
};
const TOKENIZER: Asset = Asset {
    remote: "tokenizer.json",
    name: "tokenizer.json",
    size: 17_082_730,
    sha256: "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
};

/// Per-user cache shared by all projects. `DIKT_CACHE_DIR` overrides it.
fn cache() -> Result<PathBuf> {
    let variable = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let home = || variable("HOME");
    let found = variable("DIKT_CACHE_DIR").or_else(|| {
        if cfg!(windows) {
            variable("LOCALAPPDATA").map(|path| path.join("dikt"))
        } else if cfg!(target_os = "macos") {
            home().map(|path| path.join("Library/Caches/dikt"))
        } else {
            variable("XDG_CACHE_HOME")
                .or_else(|| home().map(|path| path.join(".cache")))
                .map(|path| path.join("dikt"))
        }
    });
    found.ok_or_else(|| Error::new("No cache directory found; set DIKT_CACHE_DIR"))
}

pub fn directory() -> Result<PathBuf> {
    Ok(cache()?.join("models").join(MODEL))
}

/// Quick check by size; `setup` verifies the full contents.
pub fn installed() -> bool {
    directory().is_ok_and(|directory| {
        [WEIGHTS, TOKENIZER].iter().all(|asset| {
            fs::metadata(directory.join(asset.name)).is_ok_and(|file| file.len() == asset.size)
        })
    })
}

pub fn load() -> Result<Model> {
    let directory = directory()?;
    Model::load(
        &directory.join(WEIGHTS.name),
        &directory.join(TOKENIZER.name),
    )
}

fn digest(path: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    copy(&mut File::open(path)?, |bytes| {
        hasher.update(bytes);
        Ok(())
    })?;
    Ok(hex(&hasher.finalize()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn copy(reader: &mut dyn Read, mut each: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => each(&buffer[..count])?,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Install the model, downloading what is missing or damaged. `from` reads the files from a
/// local folder instead (for computers without internet access).
pub fn install(from: Option<&Path>, say: &mut dyn FnMut(&str)) -> Result<PathBuf> {
    let directory = directory()?;
    fs::create_dir_all(&directory)
        .map_err(|error| Error(format!("{}: {error}", directory.display())))?;
    for asset in [TOKENIZER, WEIGHTS] {
        let target = directory.join(asset.name);
        if target.is_file() {
            if digest(&target)? == asset.sha256 {
                say(&format!("{}: already installed", asset.name));
                continue;
            }
            say(&format!("{}: damaged, replacing", asset.name));
        }
        fetch(&asset, from, &directory, say)?;
    }
    Ok(directory)
}

fn fetch(
    asset: &Asset,
    from: Option<&Path>,
    directory: &Path,
    say: &mut dyn FnMut(&str),
) -> Result<()> {
    let megabytes = |bytes: u64| bytes / 1_000_000;
    let mut reader: Box<dyn Read> = match from {
        Some(folder) => {
            let path = [asset.name, asset.remote]
                .iter()
                .map(|name| crate::store::join_relative(folder, name))
                .find(|path| path.is_file())
                .ok_or_else(|| Error(format!("{}: no {}", folder.display(), asset.name)))?;
            say(&format!("{}: copying {}", asset.name, path.display()));
            Box::new(File::open(path)?)
        }
        None => {
            say(&format!(
                "{}: downloading {} MB from huggingface.co",
                asset.name,
                megabytes(asset.size)
            ));
            Box::new(request(&format!("{SOURCE}/{}", asset.remote))?)
        }
    };
    let mut partial = tempfile::Builder::new()
        .prefix(".download-")
        .tempfile_in(directory)?;
    let mut hasher = Sha256::new();
    let (mut done, mut announced) = (0u64, 0u64);
    copy(&mut reader, |bytes| {
        done += bytes.len() as u64;
        if done > asset.size {
            bail!("{}: larger than expected; not installed", asset.name);
        }
        hasher.update(bytes);
        partial.write_all(bytes)?;
        let quarter = done * 4 / asset.size;
        if asset.size > 50_000_000 && quarter > announced {
            announced = quarter;
            say(&format!("  {} MB ({}%)", megabytes(done), quarter * 25));
        }
        Ok(())
    })?;
    if hex(&hasher.finalize()) != asset.sha256 {
        bail!(
            "{}: contents do not match the expected checksum; not installed. Run the command again.",
            asset.name
        );
    }
    partial.as_file().sync_all()?;
    partial
        .persist(directory.join(asset.name))
        .map_err(|error| Error(format!("{}: {}", asset.name, error.error)))?;
    Ok(())
}

fn request(url: &str) -> Result<impl Read + use<>> {
    // `ring` builds everywhere DIKT is published, unlike the default provider's C library.
    // Installing it only fails when a provider is already there, which is just as good.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .user_agent("dikt")
        .build()
        .into();
    let response = agent.get(url).call().map_err(|error| {
        Error(format!(
            "Download failed: {error}\nWithout internet access, copy the files from another computer and run `dikt index setup --from FOLDER`."
        ))
    })?;
    Ok(response.into_body().into_reader())
}
