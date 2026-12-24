//! Small helpers without domain knowledge.

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "called by workspace initialization, SV-02")
)]
mod atomic;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "read by the lock file and the dispatcher, SV-02 on"
    )
)]
mod clock;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "called by configuration loading, SV-02")
)]
mod hash;
mod ids;
#[cfg(test)]
pub(crate) mod testing;

pub(crate) use ids::IdSource;
