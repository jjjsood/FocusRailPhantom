// SPDX-License-Identifier: GPL-3.0-only
//! Thin-lens defocus of a sharp picture with a depth for every pixel, as
//! layers of like blur composited from far to near.

use std::collections::BTreeSet;

/// The widest disc summed directly; a wider one is blurred on a coarser level.
const MAX_DISC_PX: f32 = 32.0;

/// Where the camera stands and what its lens does, in millimetres and pixels.
pub(super) struct View {
    /// The camera's way towards the subject from where the depths are measured.
    pub offset_mm: f32,
    /// The distance from the camera to its sharp plane.
    pub focus_mm: f32,
    /// The blur diameter in pixels per unit of inverse distance (1/mm).
    pub blur_px_mm: f32,
}

/// The photo of `rgb`, whose pixels lie `1 / inverse_depth` millimetres from
/// the reference position (0 for infinitely far).
pub(super) fn render(
    width: usize,
    height: usize,
    rgb: &[[f32; 3]],
    inverse_depth: &[f32],
    view: &View,
) -> Vec<[f32; 3]> {
    let View {
        offset_mm,
        focus_mm,
        blur_px_mm,
    } = *view;
    // 1 / (z - offset) from 1 / z, which also holds at infinity.
    let diameter = |rho: f32| blur_px_mm * (1.0 / focus_mm - rho / (1.0 - offset_mm * rho));
    let bands: Vec<i32> = inverse_depth
        .iter()
        .map(|&rho| band(diameter(rho)))
        .collect();
    let order: BTreeSet<i32> = bands.iter().copied().collect();

    let mut out = vec![[0.0; 3]; width * height];
    // The signed diameter grows with distance: the largest band is farthest.
    for &layer_band in order.iter().rev() {
        let (mut rho_sum, mut count) = (0.0, 0u32);
        let own = Image {
            width,
            height,
            px: (0..bands.len())
                .map(|i| {
                    if bands[i] != layer_band {
                        return [0.0; 4];
                    }
                    rho_sum += f64::from(inverse_depth[i]);
                    count += 1;
                    let [r, g, b] = rgb[i];
                    [r, g, b, 1.0]
                })
                .collect(),
        };
        let rho = (rho_sum / f64::from(count)) as f32;
        let diameter = diameter(rho).abs();
        // The layer goes on under nearer ones, its colour carried on: the
        // farthest under all of them, to leave no gap, any other only as far as
        // its blur needs.
        let reach = if Some(&layer_band) == order.last() {
            f32::INFINITY
        } else {
            diameter / 2.0 + 1.0
        };
        let distances = distances_under(&bands, layer_band, width);
        let mut layer = push_pull(&own);
        for ((px, &b), distance) in layer.px.iter_mut().zip(&bands).zip(distances) {
            *px = if b <= layer_band && distance <= reach {
                [px[0], px[1], px[2], 1.0]
            } else {
                [0.0; 4]
            };
        }
        // The camera's way changes the layer's magnification about the centre.
        let scale = 1.0 - offset_mm * rho;
        let (cx, cy) = ((width - 1) as f32 / 2.0, (height - 1) as f32 / 2.0);
        let layer = layer.resample(width, height, |x, y| {
            (cx + (x - cx) * scale, cy + (y - cy) * scale)
        });
        for (below, above) in out.iter_mut().zip(blur(layer, diameter).px) {
            for c in 0..3 {
                below[c] = below[c] * (1.0 - above[3]) + above[c];
            }
        }
    }
    out
}

/// For every pixel, how far it is from the layer of `band` by a way that only
/// crosses nearer pixels (a smaller band): 0 in the layer, infinite where no
/// such way leads.
fn distances_under(bands: &[i32], band: i32, width: usize) -> Vec<f32> {
    let mut distances: Vec<f32> = bands
        .iter()
        .map(|&b| if b == band { 0.0 } else { f32::INFINITY })
        .collect();
    // One sweep down the picture and one back up, each taking the neighbours
    // it has passed.
    let height = bands.len() / width;
    let diagonal = std::f32::consts::SQRT_2;
    for back in [false, true] {
        let turn = |i: usize, size: usize| if back { size - 1 - i } else { i };
        for row in 0..height {
            for column in 0..width {
                let (x, y) = (turn(column, width), turn(row, height));
                let i = y * width + x;
                if bands[i] >= band {
                    continue;
                }
                let passed_x = if back { x + 1 } else { x.wrapping_sub(1) };
                let passed_y = if back { y + 1 } else { y.wrapping_sub(1) };
                for (nx, ny, step) in [
                    (passed_x, y, 1.0),
                    (x, passed_y, 1.0),
                    (x.wrapping_sub(1), passed_y, diagonal),
                    (x + 1, passed_y, diagonal),
                ] {
                    if nx < width && ny < height {
                        distances[i] = distances[i].min(distances[ny * width + nx] + step);
                    }
                }
            }
        }
    }
    distances
}

/// The layer of a signed blur diameter: a pixel wide up to 8 px, then 10 %
/// apart.
fn band(diameter_px: f32) -> i32 {
    let size = diameter_px.abs();
    let steps = if size <= 8.0 {
        size.round()
    } else {
        8.0 + ((size / 8.0).ln() / 1.1f32.ln()).round()
    };
    steps as i32 * if diameter_px < 0.0 { -1 } else { 1 }
}

/// The bilinear value at (`x`, `y`); outside the picture the edge repeats.
pub(super) fn bilinear<const N: usize>(
    px: &[[f32; N]],
    width: usize,
    height: usize,
    x: f32,
    y: f32,
) -> [f32; N] {
    let x = x.clamp(0.0, (width - 1) as f32);
    let y = y.clamp(0.0, (height - 1) as f32);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
    let (tx, ty) = (x - x0 as f32, y - y0 as f32);
    let (top, bottom) = (y0 * width, y1 * width);
    std::array::from_fn(|c| {
        let upper = px[top + x0][c] * (1.0 - tx) + px[top + x1][c] * tx;
        let lower = px[bottom + x0][c] * (1.0 - tx) + px[bottom + x1][c] * tx;
        upper * (1.0 - ty) + lower * ty
    })
}

/// The pixel positions of a picture, row by row from the top.
pub(super) fn positions(width: usize, height: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..height).flat_map(move |y| (0..width).map(move |x| (x, y)))
}

/// Premultiplied colour and coverage.
#[derive(Clone)]
struct Image {
    width: usize,
    height: usize,
    px: Vec<[f32; 4]>,
}

impl Image {
    /// A picture of the given size whose pixel (x, y) is this one's value at
    /// `from(x, y)`.
    fn resample(
        &self,
        width: usize,
        height: usize,
        from: impl Fn(f32, f32) -> (f32, f32),
    ) -> Image {
        let px = positions(width, height)
            .map(|(x, y)| {
                let (sx, sy) = from(x as f32, y as f32);
                bilinear(&self.px, self.width, self.height, sx, sy)
            })
            .collect();
        Image { width, height, px }
    }

    /// Half the size: the mean of each 2 x 2 block, the last row and column of
    /// an odd size counting twice.
    fn halve(&self) -> Image {
        let (width, height) = (self.width.div_ceil(2), self.height.div_ceil(2));
        let px = positions(width, height)
            .map(|(x, y)| {
                let x1 = (2 * x + 1).min(self.width - 1);
                let top = 2 * y * self.width;
                let bottom = (2 * y + 1).min(self.height - 1) * self.width;
                let block = [top + 2 * x, top + x1, bottom + 2 * x, bottom + x1];
                std::array::from_fn(|c| block.iter().map(|&i| self.px[i][c]).sum::<f32>() / 4.0)
            })
            .collect();
        Image { width, height, px }
    }

    /// Back to `width` x `height` from `levels` halvings, bilinear.
    fn enlarge(&self, width: usize, height: usize, levels: u32) -> Image {
        let step = 0.5f32.powi(levels as i32);
        let at = |v: f32| (v + 0.5) * step - 0.5;
        self.resample(width, height, |x, y| (at(x), at(y)))
    }
}

/// The colour of `own` where its coverage is positive, elsewhere filled from
/// those pixels by averaging them over ever coarser blocks. `own` covers at
/// least one pixel.
fn push_pull(own: &Image) -> Image {
    let mut filled = own.clone();
    if own.px.iter().all(|px| px[3] > 0.0) {
        return filled;
    }
    let mut coarse = own.halve();
    for px in coarse.px.iter_mut().filter(|px| px[3] > 0.0) {
        let weight = px[3];
        *px = px.map(|v| v / weight);
    }
    let coarse = push_pull(&coarse).enlarge(own.width, own.height, 1);
    for (px, fill) in filled.px.iter_mut().zip(coarse.px) {
        if px[3] == 0.0 {
            *px = fill;
        }
    }
    filled
}

/// `layer` behind a disc of `diameter_px`. Under 1 px nothing changes.
fn blur(layer: Image, diameter_px: f32) -> Image {
    if diameter_px < 1.0 {
        return layer;
    }
    if diameter_px <= MAX_DISC_PX {
        return disc(&layer, diameter_px);
    }
    let (width, height) = (layer.width, layer.height);
    let (mut small, mut diameter, mut levels) = (layer, diameter_px, 0);
    while diameter > MAX_DISC_PX {
        (small, diameter, levels) = (small.halve(), diameter / 2.0, levels + 1);
    }
    disc(&small, diameter).enlarge(width, height, levels)
}

/// The mean over a disc, summed as one span of each row it crosses: a span's
/// sum is the difference of the row's prefix sums at its two fractional ends.
/// The edges repeat.
fn disc(source: &Image, diameter_px: f32) -> Image {
    let (width, height) = (source.width, source.height);
    let radius = diameter_px / 2.0;
    let reach = (radius - 0.5).ceil() as isize;
    let pad = reach as usize + 2;
    let padded = width + 2 * pad;

    // The row values with the edges repeated, and the sum left of each.
    let mut values = vec![[0.0f32; 4]; padded * height];
    let mut sums = vec![[0.0f64; 4]; padded * height];
    for y in 0..height {
        let mut sum = [0.0; 4];
        for x in 0..padded {
            let value = source.px[y * width + x.saturating_sub(pad).min(width - 1)];
            values[y * padded + x] = value;
            sums[y * padded + x] = sum;
            for c in 0..4 {
                sum[c] += f64::from(value[c]);
            }
        }
    }

    let mut out = vec![[0.0f32; 4]; width * height];
    let mut area = 0.0;
    for dy in -reach..=reach {
        let low = (dy as f32 - 0.5).max(-radius);
        let high = (dy as f32 + 0.5).min(radius);
        let weight = high - low;
        let middle = (low + high) / 2.0;
        let half = (radius * radius - middle * middle).max(0.0).sqrt();
        area += weight * 2.0 * half;
        // Where the span ends, from the left boundary of the pixel it centres on.
        let ends = [0.5 - half, 0.5 + half].map(|end| {
            let whole = end.floor();
            (
                (pad as isize + whole as isize) as usize,
                f64::from(end - whole),
            )
        });
        for y in 0..height {
            let row = y.saturating_add_signed(dy).min(height - 1) * padded;
            let [(from, from_part), (to, to_part)] = ends;
            for (x, px) in out[y * width..][..width].iter_mut().enumerate() {
                let (a, b) = (row + x + from, row + x + to);
                for c in 0..4 {
                    let left = sums[a][c] + from_part * f64::from(values[a][c]);
                    let right = sums[b][c] + to_part * f64::from(values[b][c]);
                    px[c] += weight * (right - left) as f32;
                }
            }
        }
    }
    for px in &mut out {
        *px = px.map(|v| v / area);
    }
    Image {
        width,
        height,
        px: out,
    }
}
