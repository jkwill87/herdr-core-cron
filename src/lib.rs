//! hcc: cron-style automations stored as herdr-core templates and run through `hc`.

pub mod agent;
pub mod cli;
pub mod config;
pub mod cron;
pub mod daemon;
pub mod doctor;
pub mod duration;
pub mod error;
pub mod format;
pub mod hc;
pub mod import;
pub mod paths;
pub mod picker;
pub mod runs;
pub mod session;
pub mod state;
pub mod template;
pub mod update;
