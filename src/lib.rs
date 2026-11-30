#![deny(clippy::all)]
#![warn(clippy::pedantic)]
#![deny(clippy::unwrap_used)]
#![deny(clippy::expect_used)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::cast_sign_loss)]
#![allow(clippy::cast_precision_loss)]
#![allow(clippy::cast_possible_wrap)]
#![allow(clippy::too_many_lines)]
#![allow(clippy::must_use_candidate)]
#![allow(clippy::struct_excessive_bools)]
#![allow(clippy::similar_names)]
#![allow(clippy::wildcard_imports)]

pub mod accounting;
pub mod agents;
pub mod auto_init;
pub mod bench;
pub mod blame_engine;
pub mod branch;
pub mod branch_meta;
pub mod cancel;
pub mod caveman;
pub mod clean;
pub mod cloud;
pub mod config;
pub mod context;
pub mod cpu;
pub mod db;
pub mod db_integrity;
#[doc(hidden)]
pub mod debug_log;
pub mod derive_table;
pub mod diagnose;
pub mod diagnostics;
pub mod display;
pub mod docs;
pub mod doctor;
pub mod dotnet;
pub mod edge_audit;
pub mod errors;
pub mod extraction;
pub mod extraction_worker;
pub mod global_benchmark;
pub mod global_db;
pub mod go_import;
pub mod graph;
pub mod grep_annotate;
pub mod hardware;
pub mod hooks;
pub mod index_scope;
pub mod integrity;
pub mod language_detection;
pub mod mcp;
pub mod memory;
pub mod memstats;
pub mod monitor;
pub mod profile;
pub mod project_manifest;
pub mod purge;
pub mod quality_diff;
pub mod redundancy;
pub mod resolution;
pub mod runtime_telemetry;
pub mod servers;
pub mod state_dir;
pub mod sync;
pub mod text;
pub mod tokensave;
pub mod types;
pub mod upgrade;
pub mod user_config;
pub mod worktree;

pub mod verify;
pub mod vulnerability;

/// Experimental Graphify file interchange.
pub mod graphify;
/// Experimental, read-only SCIP index comparison (#1100).
pub mod scip;

/// Open Knowledge Format (OKF) bundle validation and export (#858).
pub mod okf;
