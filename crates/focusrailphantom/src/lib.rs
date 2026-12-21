// SPDX-License-Identifier: GPL-3.0-only
//! A simulated macro focus rail and camera.

pub mod clock;
pub mod image;
pub mod rail;

/// The version of this library.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn reports_the_package_version() {
        assert_eq!(super::version().split('.').count(), 3);
    }
}
