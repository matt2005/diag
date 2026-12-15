// SPDX-License-Identifier: GPL-3.0-only
//! The DBC file on the phone: the summary the Utilities page shows, and the parsed database Monitor
//! decodes with. The reader is `opendiag-dbc`, the summary is its shared [`summary_lines`], and the
//! words are the catalogue's, so the phone, the window and the CLI show the same text for the same
//! file. A file is parsed when it is chosen, and the phone keeps its text for the session only.

use std::sync::Arc;

use opencardev_dbc::{Database, parse, summary_lines};
use opencardev_ffi::FfiError;
use opencardev_present::{Locale, Message};

use crate::ScanError;

/// A DBC file as the phone's file picker gave it: the name it is shown by and its text.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DbcFile {
    pub source: String,
    pub text: String,
}

/// The summary of a DBC file. `loaded` is false when the reader refused the file, and `lines` then
/// holds the refusal, which names the file and the line.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DbcSummary {
    pub loaded: bool,
    pub lines: Vec<String>,
}

/// Parses a DBC file and returns its summary: the message and signal counts, and the statements the
/// reader did not read when there are any. Opens no adapter and sends nothing.
#[uniffi::export]
pub fn dbc_summary(file: DbcFile, locale: String) -> DbcSummary {
    let locale = Locale::from_tag(&locale);
    match summary_lines(&file.source, &file.text, locale) {
        Ok(lines) => DbcSummary {
            loaded: true,
            lines,
        },
        Err(error) => DbcSummary {
            loaded: false,
            lines: vec![error.message(&file.source).render(locale)],
        },
    }
}

/// The line Monitor shows while a DBC file is in use: the file it decodes frames with.
#[uniffi::export]
pub fn dbc_in_use_line(source: String, locale: String) -> String {
    Message::DbcInUse { source: &source }.render(Locale::from_tag(&locale))
}

/// The line Monitor shows while no DBC file is in use.
#[uniffi::export]
pub fn dbc_not_loaded_line(locale: String) -> String {
    Message::DbcNotLoaded.render(Locale::from_tag(&locale))
}

/// A DBC file the reader accepted, parsed once and held for Monitor. Kotlin keeps it for the session
/// and hands it to each capture, so a capture never reads the file again. `locale` is the language
/// its refusal and decoded lines are worded in.
#[derive(uniffi::Object)]
pub struct DbcDatabase {
    pub(crate) database: Database,
    pub(crate) locale: Locale,
    source: String,
}

#[uniffi::export]
impl DbcDatabase {
    /// The name the file is shown by. Every decoded value names it.
    pub fn source(&self) -> String {
        self.source.clone()
    }
}

/// Parses a DBC file for Monitor. A refused file is an `InvalidArgument` error carrying the
/// refusal, so no capture starts with a database it could not read.
#[uniffi::export]
pub fn dbc_load(file: DbcFile, locale: String) -> Result<Arc<DbcDatabase>, ScanError> {
    let locale = Locale::from_tag(&locale);
    let database = parse(&file.source, &file.text).map_err(|error| FfiError::InvalidArgument {
        what: error.message(&file.source).render(locale),
    })?;
    Ok(Arc::new(DbcDatabase {
        database,
        locale,
        source: file.source,
    }))
}
