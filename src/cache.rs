//! Files that save work the next time, each under a name made of all it depends on.
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};

pub fn key(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
/// Publish a complete file or nothing, so an interrupted write leaves no partial cache. Only a
/// power cut could, and whatever is read from the cache is checked: waiting for the disk each
/// time would take longer than reading the subtitle.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("Cache path has no parent")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}
/// The key of a JSON value whatever the order of its fields. Whether serde_json sorts them itself
/// depends on what other crates ask of it, and stored results are found by this key.
pub(crate) fn sorted_key(value: &serde_json::Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    key(value.to_string().as_bytes())
}
/// A missing or damaged cache entry is None and gets rebuilt.
pub(crate) fn read_cache<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stored_results_are_found_whatever_the_order_of_fields() {
        // What versions up to 0.2.0 wrote, which had the fields sorted.
        let expected = "c69465dd2e38d6f4300059e8501e93b2e35c069d1989a7164bd2fa9e0418fdd3";
        for text in [
            r#"{"b":{"z":1,"a":[{"y":true,"x":"글"}]},"a":2.5}"#,
            r#"{"a":2.5,"b":{"a":[{"x":"글","y":true}],"z":1}}"#,
        ] {
            let value = serde_json::from_str(text).unwrap();
            assert_eq!(sorted_key(&value), expected);
        }
    }
}
