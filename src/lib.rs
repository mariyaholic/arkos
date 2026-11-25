//! Arkos (`mh-shimatsu-001`): volume snapshot scanner, directory rollup, diff, and static treemap.

pub mod alerts;
pub mod cli;
pub mod config;
pub mod db;
pub mod diff;
pub mod elevated;
pub mod exit;
pub mod export;
pub mod fmt;
pub mod heat;
pub mod lock;
pub mod logging;
#[cfg(feature = "panel")]
pub mod panel;
pub mod paths;
pub mod probe;
pub mod progress;
pub mod rollup;
pub mod scan;
pub mod search;
pub mod stats;
pub mod top;
pub mod tree;
pub mod treemap;
pub mod update;
pub mod volumes;
