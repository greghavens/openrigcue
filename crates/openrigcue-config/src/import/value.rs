//! Dynamically typed values read from imported Sim Racing Studio files.
//!
//! `config.ini` is an INI file of sections holding strings and string lists, `profile.db` and
//! `metadata.db` are SQLite files whose values are Python pickles of dicts, and `.srs` profiles are
//! JSON. [`LegacyValue`] models the value kinds those files can hold, keeping the distinctions
//! (int vs float, insertion-ordered dicts) that the migrations depend on.

pub use openrigcue_model::native_value::*;
