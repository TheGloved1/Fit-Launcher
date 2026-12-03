use regex::Regex;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::LazyLock;

pub static FUCKINGFAST_DDL_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    // FuckingFast has used window.open, href, and relative /dl/ links over
    // time. Match the generated endpoint itself instead of depending on one
    // particular JavaScript wrapper.
    Regex::new(r#"(?i)(https://(?:dl\.)?fuckingfast\.co/dl/[^\s\"'<>]+|/dl/[^\s\"'<>]+)"#).unwrap()
});
pub static FUCKINGFAST_SIZE_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"Size:\s*([0-9\.]+)\s*([KMGTP]?B)"#).unwrap());

#[derive(Debug, Default, Clone, Serialize, Deserialize, Type)]
pub struct DirectLink {
    pub url: String,
    pub filename: String,
    /// size in bytes
    pub size: u64,
}
#[derive(Debug, Default, Type)]
pub struct GameInfoLinks {
    pub href: String,
    pub download_links: Vec<String>,
}
