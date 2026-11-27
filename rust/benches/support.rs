//! helpers the benchmarks share

use rmapi::files::page::{Color, EncodedStroke, LayerMut, PageMut, Pen, PointBytes};

/// the first of a page's layers, to edit
pub trait FirstLayer {
    fn first_layer(&mut self) -> Option<LayerMut<'_>>;
}

impl FirstLayer for PageMut<'_> {
    fn first_layer(&mut self) -> Option<LayerMut<'_>> {
        let first = self.page().layers().next()?.id();
        self.layer(first)
    }
}

/// a hundred packed points along a short curve, as one pen stroke has them
#[must_use]
pub fn points() -> Vec<u8> {
    let mut out = Vec::with_capacity(100 * 14);
    for step in 0..100u16 {
        let along = f32::from(step);
        out.extend_from_slice(&(100.0 + along).to_le_bytes());
        out.extend_from_slice(&(along / 10.0).sin().mul_add(20.0, 200.0).to_le_bytes());
        out.extend_from_slice(&40u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(&[128, 204]);
    }
    out
}

/// a fineliner stroke through `points`
///
/// # Panics
/// If `points` is not whole packed points.
#[must_use]
pub const fn stroke(points: &[u8]) -> EncodedStroke<'_> {
    let mut stroke = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(points).unwrap(),
    );
    stroke.thickness_scale = 2.0;
    stroke
}

/// a cheap random sequence, the same every run
pub struct Rng(pub u64);

impl Rng {
    /// the next number below `bound`, or 0 for a `bound` of 0
    ///
    /// # Panics
    /// Never, in practice: the remainder is below `bound`.
    pub fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(bound.max(1)).unwrap()).unwrap()
    }
}

/// `megabytes` of bytes that do not compress
#[must_use]
pub fn body(megabytes: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9u32;
    std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state.to_le_bytes()[0]
    })
    .take(megabytes * 1024 * 1024)
    .collect()
}
