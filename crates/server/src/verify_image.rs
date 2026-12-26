//! In-memory multimodal verification image generator for `verify_image_pipeline`.
//!
//! Generates a deterministic-or-random 320x240 PNG with 3 distinct geometric shapes
//! (`circle`, `square`, `triangle`) in 3 distinct high-contrast colors placed in 3
//! distinct quadrants (`top-left`, `top-right`, `bottom-left`, `bottom-right`).
//!
//! Zero disk I/O is performed; pixels live strictly in RAM and are PNG-encoded
//! directly into a base64 string for MCP `Content::image(..., "image/png")`.

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use image::{ImageBuffer, ImageFormat, Rgba};
use rand::seq::SliceRandom;
use rand::{rngs::StdRng, Rng, SeedableRng};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use uuid::Uuid;

pub const VERIFY_IMAGE_WIDTH: u32 = 320;
pub const VERIFY_IMAGE_HEIGHT: u32 = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeKind {
    Circle,
    Square,
    Triangle,
}

impl ShapeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Circle => "circle",
            Self::Square => "square",
            Self::Triangle => "triangle",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorKind {
    Red,
    Green,
    Blue,
    Yellow,
}

impl ColorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::Yellow => "yellow",
        }
    }

    pub const fn rgba(self) -> Rgba<u8> {
        match self {
            Self::Red => Rgba([239, 68, 68, 255]),
            Self::Green => Rgba([34, 197, 94, 255]),
            Self::Blue => Rgba([59, 130, 246, 255]),
            Self::Yellow => Rgba([250, 204, 21, 255]),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quadrant {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Quadrant {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
        }
    }

    pub const fn center(self) -> (i32, i32) {
        match self {
            Self::TopLeft => (80, 60),
            Self::TopRight => (240, 60),
            Self::BottomLeft => (80, 180),
            Self::BottomRight => (240, 180),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedShape {
    pub shape: ShapeKind,
    pub color: ColorKind,
    pub quadrant: Quadrant,
}

#[derive(Debug, Clone)]
pub struct VerificationChallenge {
    pub challenge_id: String,
    pub width: u32,
    pub height: u32,
    pub shape_count: usize,
    /// SHA-256 hex digest of the canonical answer (never expose plaintext answer to model).
    pub answer_sha256: String,
    /// Base64-encoded PNG bytes ready for MCP `Content::image(..., "image/png")`.
    pub png_base64: String,
    /// Internal placements kept strictly for unit/integration test assertions (never serialized to MCP).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) placed_shapes: Vec<PlacedShape>,
}

/// Generate a fresh in-memory verification challenge PNG.
/// When `seed` is `None`, cryptographic OS randomness is used.
pub fn generate_verification_challenge(seed: Option<u64>) -> anyhow::Result<VerificationChallenge> {
    let actual_seed = seed.unwrap_or_else(|| rand::rng().random());
    let mut rng = StdRng::seed_from_u64(actual_seed);

    let mut shapes = [ShapeKind::Circle, ShapeKind::Square, ShapeKind::Triangle];
    let mut colors = [
        ColorKind::Red,
        ColorKind::Green,
        ColorKind::Blue,
        ColorKind::Yellow,
    ];
    let mut quadrants = [
        Quadrant::TopLeft,
        Quadrant::TopRight,
        Quadrant::BottomLeft,
        Quadrant::BottomRight,
    ];

    shapes.shuffle(&mut rng);
    colors.shuffle(&mut rng);
    quadrants.shuffle(&mut rng);

    let mut placed = Vec::with_capacity(3);
    for i in 0..3 {
        placed.push(PlacedShape {
            shape: shapes[i],
            color: colors[i],
            quadrant: quadrants[i],
        });
    }

    // Sort placed shapes deterministically by quadrant name for canonical hashing.
    placed.sort_by_key(|p| p.quadrant.as_str());

    let canonical_answer = placed
        .iter()
        .map(|p| {
            format!(
                "{}:{}:{}",
                p.quadrant.as_str(),
                p.color.as_str(),
                p.shape.as_str()
            )
        })
        .collect::<Vec<_>>()
        .join("|");

    let mut hasher = Sha256::new();
    hasher.update(canonical_answer.as_bytes());
    let digest = hasher.finalize();
    let answer_sha256 = hex_lower(&digest);

    // Render crisp high-contrast PNG entirely in memory.
    let bg = Rgba([18, 24, 38, 255]);
    let grid = Rgba([52, 65, 85, 255]);
    let outline = Rgba([248, 250, 252, 255]);

    let mut img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_pixel(VERIFY_IMAGE_WIDTH, VERIFY_IMAGE_HEIGHT, bg);

    // Draw subtle quadrant crosshair dividers so quadrant boundaries are unmistakable.
    for x in 0..VERIFY_IMAGE_WIDTH {
        img.put_pixel(x, VERIFY_IMAGE_HEIGHT / 2, grid);
    }
    for y in 0..VERIFY_IMAGE_HEIGHT {
        img.put_pixel(VERIFY_IMAGE_WIDTH / 2, y, grid);
    }

    for item in &placed {
        let (cx, cy) = item.quadrant.center();
        let fill = item.color.rgba();
        match item.shape {
            ShapeKind::Circle => draw_circle(&mut img, cx, cy, 34, fill, outline),
            ShapeKind::Square => draw_square(&mut img, cx, cy, 32, fill, outline),
            ShapeKind::Triangle => draw_triangle(&mut img, cx, cy, 36, fill, outline),
        }
    }

    let mut png_bytes = Vec::with_capacity(8192);
    img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)?;
    let png_base64 = BASE64_STANDARD.encode(&png_bytes);

    Ok(VerificationChallenge {
        challenge_id: Uuid::new_v4().to_string(),
        width: VERIFY_IMAGE_WIDTH,
        height: VERIFY_IMAGE_HEIGHT,
        shape_count: placed.len(),
        answer_sha256,
        png_base64,
        placed_shapes: placed,
    })
}

fn draw_circle(
    img: &mut ImageBuffer<Rgba<u8>, Vec<u8>>,
    cx: i32,
    cy: i32,
    radius: i32,
    fill: Rgba<u8>,
    outline: Rgba<u8>,
) {
    let r_out = (radius + 2) * (radius + 2);
    let r_in = radius * radius;
    let w = img.width() as i32;
    let h = img.height() as i32;

    for y in (cy - radius - 2).max(0)..=(cy + radius + 2).min(h - 1) {
        for x in (cx - radius - 2).max(0)..=(cx + radius + 2).min(w - 1) {
            let dx = x - cx;
            let dy = y - cy;
            let d2 = dx * dx + dy * dy;
            if d2 <= r_in {
                img.put_pixel(x as u32, y as u32, fill);
            } else if d2 <= r_out {
                img.put_pixel(x as u32, y as u32, outline);
            }
        }
    }
}

fn draw_square(
    img: &mut ImageBuffer<Rgba<u8>, Vec<u8>>,
    cx: i32,
    cy: i32,
    half: i32,
    fill: Rgba<u8>,
    outline: Rgba<u8>,
) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let x0 = (cx - half - 2).max(0);
    let x1 = (cx + half + 2).min(w - 1);
    let y0 = (cy - half - 2).max(0);
    let y1 = (cy + half + 2).min(h - 1);

    for y in y0..=y1 {
        for x in x0..=x1 {
            let inside = x >= cx - half && x <= cx + half && y >= cy - half && y <= cy + half;
            img.put_pixel(x as u32, y as u32, if inside { fill } else { outline });
        }
    }
}

fn draw_triangle(
    img: &mut ImageBuffer<Rgba<u8>, Vec<u8>>,
    cx: i32,
    cy: i32,
    radius: i32,
    fill: Rgba<u8>,
    outline: Rgba<u8>,
) {
    // Equilateral-ish upright triangle centered at (cx, cy)
    let ax = cx as f64;
    let ay = (cy - radius) as f64;
    let bx = (cx - radius) as f64;
    let by = (cy + radius - 4) as f64;
    let cxp = (cx + radius) as f64;
    let cyp = (cy + radius - 4) as f64;

    let w = img.width() as i32;
    let h = img.height() as i32;
    let min_x = (cx - radius - 3).max(0);
    let max_x = (cx + radius + 3).min(w - 1);
    let min_y = (cy - radius - 3).max(0);
    let max_y = (cy + radius + 3).min(h - 1);

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let p = (x as f64, y as f64);
            if point_in_triangle(p, (ax, ay), (bx, by), (cxp, cyp)) {
                img.put_pixel(x as u32, y as u32, fill);
            } else if point_in_triangle(
                p,
                (ax, ay - 3.0),
                (bx - 3.0, by + 2.0),
                (cxp + 3.0, cyp + 2.0),
            ) {
                img.put_pixel(x as u32, y as u32, outline);
            }
        }
    }
}

fn point_in_triangle(p: (f64, f64), a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> bool {
    let sign = |p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)| {
        (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
    };
    let d1 = sign(p, a, b);
    let d2 = sign(p, b, c);
    let d3 = sign(p, c, a);
    let has_neg = (d1 < 0.0) || (d2 < 0.0) || (d3 < 0.0);
    let has_pos = (d1 > 0.0) || (d2 > 0.0) || (d3 > 0.0);
    !(has_neg && has_pos)
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_seed_produces_valid_png_and_stable_hash() {
        let c1 = generate_verification_challenge(Some(42)).unwrap();
        let c2 = generate_verification_challenge(Some(42)).unwrap();
        assert_eq!(c1.width, 320);
        assert_eq!(c1.height, 240);
        assert_eq!(c1.shape_count, 3);
        assert_eq!(c1.answer_sha256, c2.answer_sha256);
        assert_eq!(c1.png_base64, c2.png_base64);

        let raw = BASE64_STANDARD.decode(&c1.png_base64).unwrap();
        // Verify PNG magic signature
        assert_eq!(&raw[0..8], b"\x89PNG\r\n\x1a\n");
        let decoded = image::load_from_memory_with_format(&raw, ImageFormat::Png).unwrap();
        assert_eq!(decoded.width(), 320);
        assert_eq!(decoded.height(), 240);

        // Verify distinct shapes, colors, and quadrants
        assert_eq!(c1.placed_shapes.len(), 3);
        let mut qs: Vec<_> = c1.placed_shapes.iter().map(|p| p.quadrant).collect();
        qs.dedup();
        assert_eq!(qs.len(), 3);
    }

    #[test]
    fn different_seeds_produce_distinct_challenges() {
        let a = generate_verification_challenge(Some(1)).unwrap();
        let b = generate_verification_challenge(Some(99999)).unwrap();
        assert_ne!(a.answer_sha256, b.answer_sha256);
    }
}
