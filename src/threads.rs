//! How many processor threads the parallel work (reading, embedding, comparing) may use.

use crate::settings::Settings;

/// More threads than this are certainly a typing mistake.
pub const MOST: u16 = 256;

/// The number of threads and where it comes from: the `--threads` option, then
/// `RAYON_NUM_THREADS`, then `dikt.toml`, then half of the logical cores.
fn choose(
    option: Option<u16>,
    environment: Option<&str>,
    setting: Option<u16>,
    cores: usize,
) -> (usize, String) {
    let environment = environment
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|threads| (1..=MOST).contains(threads));
    if let Some(threads) = option {
        (threads.into(), "--threads".into())
    } else if let Some(threads) = environment {
        (threads.into(), "RAYON_NUM_THREADS".into())
    } else if let Some(threads) = setting {
        (threads.into(), "dikt.toml".into())
    } else {
        let half = (cores / 2).max(1);
        (half, format!("half of {cores} logical cores"))
    }
}

/// Apply the limit to the whole process. Call it before any parallel work: only the first call
/// has an effect. Returns where the number comes from.
pub fn limit(option: Option<u16>, settings: &Settings) -> String {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let environment = std::env::var("RAYON_NUM_THREADS").ok();
    let (threads, origin) = choose(
        option,
        environment.as_deref(),
        settings.search.threads,
        cores,
    );
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build_global();
    origin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_of_the_cores_but_at_least_one() {
        for (cores, threads) in [(1, 1), (2, 1), (3, 1), (6, 3), (12, 6)] {
            assert_eq!(choose(None, None, None, cores).0, threads);
        }
    }

    #[test]
    fn option_then_environment_then_setting() {
        assert_eq!(choose(Some(2), Some("3"), Some(4), 12).0, 2);
        assert_eq!(choose(None, Some("3"), Some(4), 12).0, 3);
        assert_eq!(choose(None, None, Some(4), 12).0, 4);
        for unusable in ["", "0", "many", "-1", "100000"] {
            assert_eq!(choose(None, Some(unusable), Some(4), 12).0, 4);
        }
    }
}
