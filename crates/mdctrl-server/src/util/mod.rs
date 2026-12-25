//! Small helpers without domain knowledge.

mod atomic;
mod clock;
mod hash;
mod ids;
mod positions;
pub(crate) mod sqlite;
#[cfg(test)]
pub(crate) mod testing;

#[cfg(test)]
pub(crate) use atomic::create_with;
pub(crate) use atomic::{Fallback, create_file, rename_file, replace_file};
#[cfg(test)]
pub(crate) use clock::ManualClock;
pub(crate) use clock::{Clock, SystemClock, to_timestamp};
pub(crate) use hash::{fingerprint, sha256_hex};
pub(crate) use ids::IdSource;
pub(crate) use positions::Positions;
