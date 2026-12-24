// SPDX-License-Identifier: GPL-3.0-only
//! A simulated macro focus rail, camera and turntable.

pub mod camera;
pub mod clock;
pub mod image;
pub mod profile;
pub mod rail;
pub mod turntable;

use std::error::Error;
use std::fmt;

/// A parameter a device cannot be built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParamError {
    /// The name of the parameter field.
    pub field: &'static str,
    /// What that field must be.
    pub reason: &'static str,
}

impl fmt::Display for ParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.field, self.reason)
    }
}

impl Error for ParamError {}

/// The version of this library.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn reports_the_package_version() {
        let release = super::version().split('-').next().unwrap_or_default();
        assert_eq!(release.split('.').count(), 3);
    }
}
