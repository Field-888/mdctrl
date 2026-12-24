//! Workspace discovery, locking, initialization, configuration and scanning (SV-02, SV-04, SV-14).

mod config;
mod fs;
mod init;
mod lock;
mod meta;
mod open;
mod root;
mod server_file;
#[cfg(test)]
mod tests;

pub(crate) use open::{Host, initialize};
