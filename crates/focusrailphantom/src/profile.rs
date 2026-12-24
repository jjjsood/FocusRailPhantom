// SPDX-License-Identifier: GPL-3.0-only
//! Rails, cameras and turntables described in TOML.

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::camera::{CameraParams, exposure_list};
use crate::image::{Optics, PhotoError};
use crate::rail::RailParams;
use crate::turntable::TurntableParams;

#[cfg(test)]
mod tests;

const RAILS: [(&str, &str); 3] = [
    (
        "fine-lead-screw",
        include_str!("../profiles/rail/fine-lead-screw.toml"),
    ),
    (
        "standard-stepper",
        include_str!("../profiles/rail/standard-stepper.toml"),
    ),
    (
        "long-travel",
        include_str!("../profiles/rail/long-travel.toml"),
    ),
];

const CAMERAS: [(&str, &str); 3] = [
    (
        "mirrorless-electronic-shutter",
        include_str!("../profiles/camera/mirrorless-electronic-shutter.toml"),
    ),
    (
        "dslr-with-flash",
        include_str!("../profiles/camera/dslr-with-flash.toml"),
    ),
    (
        "entry-body-small-buffer",
        include_str!("../profiles/camera/entry-body-small-buffer.toml"),
    ),
];

const TURNTABLES: [(&str, &str); 1] = [(
    "full-turn",
    include_str!("../profiles/turntable/full-turn.toml"),
)];

/// A class of rail.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RailProfile {
    /// What kind of rail this stands for.
    pub description: String,
    /// The [`Shot::shake_direction_rad`](crate::image::Shot::shake_direction_rad)
    /// of a photo taken while this rail moves or still swings.
    pub shake_direction_rad: f64,
    pub rail: RailParams,
}

/// A class of camera with its lens.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraProfile {
    /// What kind of camera this stands for.
    pub description: String,
    /// The exposure times the camera offers, in seconds and ascending order,
    /// for [`Camera::offer_exposures`](crate::camera::Camera::offer_exposures);
    /// `camera.exposure_s` is one of them. Without the key a camera offers that
    /// one time.
    pub offered_exposures_s: Option<Vec<f64>>,
    pub camera: CameraParams,
    pub lens: Optics,
}

/// A class of turntable.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurntableProfile {
    /// What kind of turntable this stands for.
    pub description: String,
    pub turntable: TurntableParams,
}

impl RailProfile {
    /// The names [`shipped`](Self::shipped) knows.
    pub fn names() -> Vec<&'static str> {
        RAILS.iter().map(|&(name, _)| name).collect()
    }

    /// The profile that comes with the library under `name`.
    pub fn shipped(name: &str) -> Result<Self, ProfileError> {
        Self::from_toml(name, shipped_text(&RAILS, name)?)
    }

    /// The profile in the file at `path`.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ProfileError> {
        let path = path.as_ref();
        Self::from_toml(&path.display().to_string(), &read(path)?)
    }

    /// The profile in `text`; errors call it `profile`.
    pub fn from_toml(profile: &str, text: &str) -> Result<Self, ProfileError> {
        let parsed: Self = parse(profile, text, &[("rail", rejects::<RailParams>)])?;
        if let Err(error) = parsed.rail.validate() {
            let path = format!("rail.{}", error.field);
            return Err(invalid(profile, text, &path, error.reason));
        }
        if !parsed.shake_direction_rad.is_finite() {
            let path = "shake_direction_rad";
            return Err(invalid(profile, text, path, "must be a finite angle"));
        }
        Ok(parsed)
    }
}

impl CameraProfile {
    /// The names [`shipped`](Self::shipped) knows.
    pub fn names() -> Vec<&'static str> {
        CAMERAS.iter().map(|&(name, _)| name).collect()
    }

    /// The profile that comes with the library under `name`.
    pub fn shipped(name: &str) -> Result<Self, ProfileError> {
        Self::from_toml(name, shipped_text(&CAMERAS, name)?)
    }

    /// The profile in the file at `path`.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ProfileError> {
        let path = path.as_ref();
        Self::from_toml(&path.display().to_string(), &read(path)?)
    }

    /// The profile in `text`; errors call it `profile`.
    pub fn from_toml(profile: &str, text: &str) -> Result<Self, ProfileError> {
        let sections: [Section; 2] = [
            ("camera", rejects::<CameraParams>),
            ("lens", rejects::<Optics>),
        ];
        let parsed: Self = parse(profile, text, &sections)?;
        if let Err(error) = parsed.camera.validate() {
            let path = format!("camera.{}", error.field);
            return Err(invalid(profile, text, &path, error.reason));
        }
        if let Some(times_s) = &parsed.offered_exposures_s {
            let exposure = Duration::try_from_secs_f64(parsed.camera.exposure_s)
                .expect("a validated camera has an exposure time");
            if let Err(error) = exposure_list(times_s, exposure) {
                // The list is a key of its own, the exposure one of the camera.
                let path = match error.field {
                    "exposure_s" => "camera.exposure_s",
                    list => list,
                };
                return Err(invalid(profile, text, path, error.reason));
            }
        }
        if let Err(error) = parsed.lens.validate() {
            let PhotoError::Optics { field, reason, .. } = error else {
                unreachable!("validating optics refuses only the optics");
            };
            return Err(invalid(profile, text, &format!("lens.{field}"), reason));
        }
        Ok(parsed)
    }
}

impl TurntableProfile {
    /// The names [`shipped`](Self::shipped) knows.
    pub fn names() -> Vec<&'static str> {
        TURNTABLES.iter().map(|&(name, _)| name).collect()
    }

    /// The profile that comes with the library under `name`.
    pub fn shipped(name: &str) -> Result<Self, ProfileError> {
        Self::from_toml(name, shipped_text(&TURNTABLES, name)?)
    }

    /// The profile in the file at `path`.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ProfileError> {
        let path = path.as_ref();
        Self::from_toml(&path.display().to_string(), &read(path)?)
    }

    /// The profile in `text`; errors call it `profile`.
    pub fn from_toml(profile: &str, text: &str) -> Result<Self, ProfileError> {
        let sections: [Section; 1] = [("turntable", rejects::<TurntableParams>)];
        let parsed: Self = parse(profile, text, &sections)?;
        if let Err(error) = parsed.turntable.validate() {
            let path = format!("turntable.{}", error.field);
            return Err(invalid(profile, text, &path, error.reason));
        }
        Ok(parsed)
    }
}

/// A profile that cannot be loaded.
#[derive(Debug)]
pub enum ProfileError {
    /// No shipped profile of that kind has this name.
    UnknownName {
        name: String,
        /// The names there are.
        existing: Vec<&'static str>,
    },
    /// The profile's file cannot be read.
    Read { path: PathBuf, error: io::Error },
    /// The text is not a profile.
    Parse { profile: String, detail: String },
    /// A field holds a value no device can have.
    Invalid {
        profile: String,
        /// The field with its section, as in `rail.step_nm`.
        path: String,
        value: String,
        /// What the field must be.
        reason: &'static str,
    },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownName { name, existing } => write!(
                f,
                "no shipped profile is called \"{name}\"; there are {}",
                existing.join(", ")
            ),
            Self::Read { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Parse { profile, detail } => write!(f, "{profile}: {detail}"),
            Self::Invalid {
                profile,
                path,
                value,
                reason,
            } => write!(f, "{profile}: {path} {reason}, not {value}"),
        }
    }
}

impl Error for ProfileError {}

fn shipped_text(
    shipped: &[(&'static str, &'static str)],
    name: &str,
) -> Result<&'static str, ProfileError> {
    match shipped.iter().find(|(known, _)| *known == name) {
        Some(&(_, text)) => Ok(text),
        None => Err(ProfileError::UnknownName {
            name: name.to_owned(),
            existing: shipped.iter().map(|&(name, _)| name).collect(),
        }),
    }
}

fn read(path: &Path) -> Result<String, ProfileError> {
    fs::read_to_string(path).map_err(|error| ProfileError::Read {
        path: path.to_owned(),
        error,
    })
}

/// A section of a profile, and whether a value is wrong for it.
type Section = (&'static str, fn(toml::Value) -> bool);

fn rejects<T: DeserializeOwned>(value: toml::Value) -> bool {
    value.try_into::<T>().is_err()
}

fn parse<T: DeserializeOwned>(
    profile: &str,
    text: &str,
    sections: &[Section],
) -> Result<T, ProfileError> {
    toml::from_str(text).map_err(|error| {
        // The parser names a key without its section, so find the section that
        // fails by itself. A text that is no TOML has none.
        let place = text.parse::<toml::Table>().ok().map(|table| {
            sections
                .iter()
                .find(|(name, rejects)| table.get(*name).cloned().is_some_and(rejects))
                .map_or_else(
                    || "at the top level: ".to_owned(),
                    |(name, _)| format!("in [{name}]: "),
                )
        });
        ProfileError::Parse {
            profile: profile.to_owned(),
            detail: format!("{}{error}", place.unwrap_or_default()),
        }
    })
}

/// The refusal of the field at `path` of `text`.
fn invalid(profile: &str, text: &str, path: &str, reason: &'static str) -> ProfileError {
    let table: toml::Table = text.parse().expect("a text that deserialised is a table");
    let value = match path.split_once('.') {
        Some((section, key)) => &table[section][key],
        None => &table[path],
    };
    // A float as TOML prints it can run to hundreds of digits.
    let value = value.as_float().map_or_else(
        || value.to_string(),
        |float| format!("{float:?}").to_lowercase(),
    );
    ProfileError::Invalid {
        profile: profile.to_owned(),
        path: path.to_owned(),
        value,
        reason,
    }
}
