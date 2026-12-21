// SPDX-License-Identifier: GPL-3.0-only
//! The photo a camera on a focus rail takes of a scene.
//!
//! A [`Scene`] is a sharp picture with a depth for every pixel, seen from the
//! rail's reference position. Its lens and framing are fixed; a [`Shot`] picks
//! where the camera stands, the f-number and how much it shakes.
//!
//! # Geometry
//!
//! A rail offset moves the camera along its view axis, positive towards the
//! subject, with its focus distance `s` unchanged. A point at reference depth
//! `z` then lies `d = z - offset` away, is magnified by `z / d` about the image
//! centre and blurs over `(F / Nw) * F * |1/s - 1/d|` on the sensor. `F` is the
//! scene's focal length (the distance of its image plane), and `Nw = N * (1 +
//! F / s)` the working f-number of a lens marked `N`. A point is therefore
//! sharpest at offset `z - s`. Offsets reach as far as the sharp plane stays
//! between the nearest and the farthest surface of the scene.
//!
//! # Shake
//!
//! A shaking camera smears the defocused photo along a line whose length is
//! the shake at the scene's magnification `F / s`. A smear of half a pixel or
//! less leaves the photo untouched.
//!
//! # Pixels
//!
//! Linear light, RGB as `f32`, 1.0 = full scale, rows from the top. The same
//! scene and shot give the same pixels.
//!
//! # Accuracy
//!
//! Against path-traced thin-lens pictures of the shipped scene at rail offsets
//! of -1.67, 0 and +1.67 mm, a photo is closer to the picture of its own
//! position than to those 0.83 mm before and after it. The mean absolute
//! difference, 48 px in from the edges, is 0.0048 to 0.0057 against 0.010 to
//! 0.014 at f/8, and 0.0081 to 0.0093 against 0.013 to 0.017 at f/4. Nearer the
//! edges the blur reaches beyond the scene's picture, whose edge pixels stand in
//! for it.

mod defocus;
#[cfg(test)]
mod tests;

use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use defocus::bilinear;

/// The marked f-numbers a lens can be set to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Optics {
    pub min_f_number: f64,
    pub max_f_number: f64,
}

impl Optics {
    /// Rejects a range no lens can have.
    pub fn validate(&self) -> Result<(), PhotoError> {
        let refuse = |field, value, reason| {
            Err(PhotoError::Optics {
                field,
                value,
                reason,
            })
        };
        let Self {
            min_f_number: min,
            max_f_number: max,
        } = *self;
        if !(min.is_finite() && min > 0.0) {
            refuse("min_f_number", min, "must be a positive number")
        } else if !(max.is_finite() && max >= min) {
            refuse(
                "max_f_number",
                max,
                "must be a number of at least min_f_number",
            )
        } else {
            Ok(())
        }
    }
}

/// One release of the shutter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shot {
    /// The camera's rail position from the scene's reference position,
    /// positive towards the subject.
    pub offset_nm: i64,
    /// The f-number marked on the lens.
    pub f_number: f64,
    /// How far the camera travels sideways during the exposure.
    pub shake_nm: f64,
    /// The direction of the shake in the picture, from +x (right) towards +y
    /// (down).
    pub shake_direction_rad: f64,
}

impl Shot {
    /// The shake of an exposure: the larger of the residual swing and the way
    /// the carriage covers while the shutter is open. The two come from
    /// [`Rail::residual_amplitude_nm`](crate::rail::Rail::residual_amplitude_nm)
    /// and [`Rail::motion`](crate::rail::Rail::motion).
    pub fn shake_nm(residual_nm: f64, velocity_nm_per_s: f64, exposure: Duration) -> f64 {
        residual_nm.max(velocity_nm_per_s.abs() * exposure.as_secs_f64())
    }
}

/// A picture in linear light.
#[derive(Debug, Clone, PartialEq)]
pub struct Photo {
    pub width: usize,
    pub height: usize,
    /// Red, green and blue of each pixel, rows from the top; 1.0 = full scale.
    pub rgb: Vec<f32>,
}

/// A photo that cannot be taken.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhotoError {
    /// The [`Optics`] describe no lens.
    Optics {
        /// The name of the field.
        field: &'static str,
        value: f64,
        /// What that field must be.
        reason: &'static str,
    },
    /// The sharp plane would leave the scene.
    Offset {
        offset_nm: i64,
        min_nm: i64,
        max_nm: i64,
    },
    /// The lens cannot be set to this f-number.
    FNumber {
        f_number: f64,
        min_f_number: f64,
        max_f_number: f64,
    },
    /// The shake is negative or not finite.
    Shake { shake_nm: f64 },
    /// The shake direction is not finite.
    Direction { shake_direction_rad: f64 },
}

impl fmt::Display for PhotoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Optics {
                field,
                value,
                reason,
            } => write!(f, "{field} {reason}, not {value}"),
            Self::Offset {
                offset_nm,
                min_nm,
                max_nm,
            } => write!(
                f,
                "rail offset {offset_nm} nm is outside the scene's travel of {min_nm} to {max_nm} nm"
            ),
            Self::FNumber {
                f_number,
                min_f_number,
                max_f_number,
            } => write!(
                f,
                "f/{f_number} is outside the lens's range of f/{min_f_number} to f/{max_f_number}"
            ),
            Self::Shake { shake_nm } => {
                write!(f, "the shake must be 0 nm or more, not {shake_nm}")
            }
            Self::Direction {
                shake_direction_rad,
            } => write!(
                f,
                "the shake direction must be a finite angle, not {shake_direction_rad}"
            ),
        }
    }
}

impl Error for PhotoError {}

/// A scene folder that cannot be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneError {
    /// The file or the key of `scene.json`.
    pub item: String,
    /// What is wrong with it.
    pub problem: String,
}

impl SceneError {
    fn new(item: &str, problem: impl fmt::Display) -> Self {
        Self {
            item: item.to_owned(),
            problem: problem.to_string(),
        }
    }
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.item, self.problem)
    }
}

impl Error for SceneError {}

/// A scene a camera on the rail looks at.
#[derive(Debug)]
pub struct Scene {
    width: usize,
    height: usize,
    rgb: Vec<[f32; 3]>,
    /// 1/mm, 0 for infinitely far.
    inverse_depth: Vec<f32>,
    focal_mm: f64,
    sensor_width_mm: f64,
    focus_m: f64,
    /// The first and last rail offset a photo can be taken from.
    travel_nm: (i64, i64),
}

impl Scene {
    /// Loads a scene folder: `scene.json` with the camera, a 16-bit linear RGB
    /// PNG and a depth map of little-endian `f32` metres, one per pixel.
    pub fn load(dir: impl AsRef<Path>) -> Result<Self, SceneError> {
        let dir = dir.as_ref();
        let text =
            fs::read(dir.join("scene.json")).map_err(|e| SceneError::new("scene.json", e))?;
        let meta: Value =
            serde_json::from_slice(&text).map_err(|e| SceneError::new("scene.json", e))?;
        let entry = |key: &str| {
            meta.pointer(&format!("/{}", key.replace('.', "/")))
                .ok_or_else(|| SceneError::new(key, "missing from scene.json"))
        };
        let number = |key: &str| {
            entry(key)?
                .as_f64()
                .filter(|&x| x > 0.0)
                .ok_or_else(|| SceneError::new(key, "not a positive number"))
        };
        let side = |key: &str| {
            entry(key)?
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n > 0)
                .map(|n| n as usize)
                .ok_or_else(|| SceneError::new(key, "not a number of pixels"))
        };
        let name = |key: &str| {
            entry(key)?
                .as_str()
                .ok_or_else(|| SceneError::new(key, "not a file name"))
        };
        let (width, height) = (side("resolution.0")?, side("resolution.1")?);
        let focal_mm = number("camera.focal_mm")?;
        let sensor_width_mm = number("camera.sensor_width_mm")?;
        let focus_m = number("camera.focus_m")?;
        let rgb = read_rgb16(dir, name("image.file")?, width, height)?;

        let depth_file = name("depth.file")?;
        let background = number("depth.background")? as f32;
        let failed = |problem: String| SceneError::new(depth_file, problem);
        let bytes = fs::read(dir.join(depth_file)).map_err(|e| failed(e.to_string()))?;
        // The PNG of this size is in memory, so the product cannot overflow.
        let expected = width * height * 4;
        if bytes.len() != expected {
            return Err(failed(format!(
                "{} bytes, not the {expected} of {width}x{height} values",
                bytes.len()
            )));
        }
        let mut depth_m: Vec<f32> = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        if let Some(z) = depth_m.iter().find(|z| !(z.is_finite() && **z > 0.0)) {
            return Err(failed(format!("holds {z}, which is no depth")));
        }
        for z in depth_m.iter_mut().filter(|z| **z >= background) {
            *z = f32::INFINITY;
        }
        if depth_m.iter().all(|z| z.is_infinite()) {
            return Err(failed("holds no surface, only background".to_owned()));
        }
        Ok(Self::new(
            width,
            height,
            rgb,
            &depth_m,
            focal_mm,
            sensor_width_mm,
            focus_m,
        ))
    }

    /// `depth_m` is positive everywhere and finite somewhere.
    fn new(
        width: usize,
        height: usize,
        rgb: Vec<[f32; 3]>,
        depth_m: &[f32],
        focal_mm: f64,
        sensor_width_mm: f64,
        focus_m: f64,
    ) -> Self {
        let (near, far) = depth_m
            .iter()
            .filter(|z| z.is_finite())
            .fold((f32::INFINITY, 0.0f32), |(near, far), &z| {
                (near.min(z), far.max(z))
            });
        let nm = |m: f64| m * 1e9;
        let (near, far) = (f64::from(near), f64::from(far));
        let travel_nm = (
            nm(near - focus_m).ceil() as i64,
            // The camera also stops short of the nearest surface.
            (nm(far - focus_m).floor() as i64).min(nm(near).ceil() as i64 - 1),
        );
        Self {
            width,
            height,
            rgb,
            inverse_depth: depth_m.iter().map(|z| 0.001 / z).collect(),
            focal_mm,
            sensor_width_mm,
            focus_m,
            travel_nm,
        }
    }

    /// The photo of `shot` through a lens of `optics`, at the scene's
    /// resolution.
    pub fn photo(&self, optics: &Optics, shot: &Shot) -> Result<Photo, PhotoError> {
        optics.validate()?;
        let Shot {
            offset_nm,
            f_number,
            shake_nm,
            shake_direction_rad,
        } = *shot;
        let (min_nm, max_nm) = self.travel_nm;
        if !(min_nm..=max_nm).contains(&offset_nm) {
            return Err(PhotoError::Offset {
                offset_nm,
                min_nm,
                max_nm,
            });
        }
        let Optics {
            min_f_number,
            max_f_number,
        } = *optics;
        if !(min_f_number..=max_f_number).contains(&f_number) {
            return Err(PhotoError::FNumber {
                f_number,
                min_f_number,
                max_f_number,
            });
        }
        if !(shake_nm.is_finite() && shake_nm >= 0.0) {
            return Err(PhotoError::Shake { shake_nm });
        }
        if !shake_direction_rad.is_finite() {
            return Err(PhotoError::Direction {
                shake_direction_rad,
            });
        }

        // The sensor width spans the longer side of the picture.
        let px_per_mm = self.width.max(self.height) as f64 / self.sensor_width_mm;
        let magnification = self.focal_mm / (1000.0 * self.focus_m);
        let working_f_number = f_number * (1.0 + magnification);
        let view = defocus::View {
            offset_mm: (offset_nm as f64 * 1e-6) as f32,
            focus_mm: (self.focus_m * 1e3) as f32,
            blur_px_mm: (self.focal_mm * self.focal_mm / working_f_number * px_per_mm) as f32,
        };
        let rgb = defocus::render(
            self.width,
            self.height,
            &self.rgb,
            &self.inverse_depth,
            &view,
        );
        let rgb = smear(
            rgb,
            self.width,
            self.height,
            shake_nm * 1e-6 * magnification * px_per_mm,
            shake_direction_rad,
        );
        Ok(Photo {
            width: self.width,
            height: self.height,
            rgb: rgb.into_flattened(),
        })
    }
}

/// The mean of bilinear copies spread evenly over a line `length_px` long at
/// `direction_rad`, centred on the picture. Half a pixel or less leaves it as
/// it is.
fn smear(
    rgb: Vec<[f32; 3]>,
    width: usize,
    height: usize,
    length_px: f64,
    direction_rad: f64,
) -> Vec<[f32; 3]> {
    if length_px <= 0.5 {
        return rgb;
    }
    // Past this many, copies lie more than a pixel apart, which keeps an
    // absurd length from running for ever.
    let steps = (length_px.ceil() as usize).min(2 * (width + height));
    let (sin, cos) = direction_rad.sin_cos();
    let shifts: Vec<(f32, f32)> = (0..=steps)
        .map(|i| {
            let along = length_px * (i as f64 / steps as f64 - 0.5);
            ((along * cos) as f32, (along * sin) as f32)
        })
        .collect();
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x as f32, y as f32)))
        .map(|(x, y)| {
            let mut sum = [0.0; 3];
            for &(dx, dy) in &shifts {
                let copy = bilinear(&rgb, width, height, x + dx, y + dy);
                for c in 0..3 {
                    sum[c] += copy[c];
                }
            }
            sum.map(|v| v / shifts.len() as f32)
        })
        .collect()
}

/// The pixels of the 16-bit RGB PNG `name` in `dir`.
fn read_rgb16(
    dir: &Path,
    name: &str,
    width: usize,
    height: usize,
) -> Result<Vec<[f32; 3]>, SceneError> {
    let failed = |e: &dyn fmt::Display| SceneError::new(name, e);
    let file = File::open(dir.join(name)).map_err(|e| failed(&e))?;
    let mut reader = png::Decoder::new(BufReader::new(file))
        .read_info()
        .map_err(|e| failed(&e))?;
    let info = reader.info();
    if (info.width as usize, info.height as usize) != (width, height)
        || (info.color_type, info.bit_depth) != (png::ColorType::Rgb, png::BitDepth::Sixteen)
    {
        return Err(failed(&format_args!(
            "not a {width}x{height} 16-bit RGB PNG"
        )));
    }
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| failed(&"too large to decode"))?;
    let mut bytes = vec![0; size];
    reader.next_frame(&mut bytes).map_err(|e| failed(&e))?;
    let sample = |pair: &[u8]| f32::from(u16::from_be_bytes([pair[0], pair[1]])) / 65535.0;
    Ok(bytes
        .chunks_exact(6)
        .map(|px| std::array::from_fn(|c| sample(&px[2 * c..])))
        .collect())
}
