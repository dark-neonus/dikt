//! DIKT: decisions, ideas, knowledge and tasks as validated local Markdown.

// The plain form reads the same for constant and variable sizes.
#![allow(clippy::chunks_exact_to_as_chunks)]

pub mod cli;
pub mod convert;
pub mod error;
pub mod index;
pub mod init;
pub mod model;
pub mod search;
pub mod settings;
pub mod setup;
pub mod store;
pub mod text;
pub mod threads;
pub mod tokenizer;
pub mod update;
pub mod views;
pub mod yaml;

pub use error::{Error, Result};
