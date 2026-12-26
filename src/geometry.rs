//! How a video track's sample grid maps to a display, as the core
//! record ([`VideoGeometry`]): the `pasp`, `clap` and `fiel` sample-
//! description extensions (QTFF 2012-08-14 Table 3-2) and the track
//! and movie header matrices.

use oxideav_core::Rational;
use oxideav_core::geometry::{CleanAperture, DisplayMatrix, FieldOrder, VideoGeometry};

use crate::header::{Mvhd, Tkhd};
use crate::media_meta::Clap;
use crate::track::SampleDescription;

/// The geometry of a video track whose stream reports pictures of
/// `width` × `height`.
///
/// Without a `pasp`, a track header whose size has another shape than
/// the picture still states the pixel aspect ratio: the picture is
/// scaled to the track's width and height before the matrix applies
/// (ISO/IEC 14496-12 §8.3.2.3).
pub(crate) fn video_geometry(
    desc: &SampleDescription,
    tkhd: &Tkhd,
    mvhd: Option<&Mvhd>,
    width: Option<u32>,
    height: Option<u32>,
) -> VideoGeometry {
    let mut g = VideoGeometry::new();
    let size = width.zip(height).filter(|&(w, h)| w > 0 && h > 0);
    g.pixel_aspect = match &desc.pasp {
        Some(p) if p.h_spacing > 0 && p.v_spacing > 0 => Some(Rational::new(
            i64::from(p.h_spacing),
            i64::from(p.v_spacing),
        )),
        // (The size of a track with a clean aperture is the
        // aperture's, so it says nothing of the whole picture.)
        // (Nor does a track size of the shape the sample description
        // declares: the stream then reports another picture than the
        // one the header was written for, a cropping window say, and
        // the header states no scaling.)
        _ => size
            .filter(|_| desc.clap.is_none() && !same_shape(desc, tkhd))
            .and_then(|(w, h)| {
                VideoGeometry::pixel_aspect_for_display(w, h, tkhd.width_fp, tkhd.height_fp)
            })
            .filter(|r| r.num != r.den),
    };
    g.clean_aperture = desc.clap.as_ref().and_then(|c| {
        let stated = (u32::from(desc.width), u32::from(desc.height));
        clean_aperture(c, stated, size?)
    });
    if let Some(f) = &desc.fiel {
        g.field_order = FieldOrder::from_field_atom(f.field_count, f.field_ordering);
    }
    g.display_matrix = display_matrix(&tkhd.matrix, mvhd.map(|m| &m.matrix));
    g
}

/// Whether the track header's size has the shape of the picture the
/// sample description declares (its default, ISO/IEC 14496-12
/// §8.3.2.3: "the pixel dimensions of the images are the default
/// values").
fn same_shape(desc: &SampleDescription, tkhd: &Tkhd) -> bool {
    u64::from(tkhd.width_fp) * u64::from(desc.height)
        == u64::from(tkhd.height_fp) * u64::from(desc.width)
}

/// `clap` as the core record. The offsets are from the centre of the
/// picture the sample description declares (`described`); the stream
/// may report a smaller one (`output`, the parameter sets' cropping
/// window, which cuts padding rows and columns off the bottom and the
/// right), whose centre lies half the difference up and to the left.
fn clean_aperture(c: &Clap, described: (u32, u32), output: (u32, u32)) -> Option<CleanAperture> {
    let fraction = |n: i64, d: u32| Rational::new(n, i64::from(d));
    let offset = |n: i32, d: u32, described: u32, output: u32| {
        let off = fraction(i64::from(n), d);
        // (Described sizes are 16-bit: nothing below leaves an i64.)
        let cut = i64::from(described.saturating_sub(output));
        if cut == 0 || d == 0 {
            off
        } else {
            Rational::new(2 * off.num + cut * off.den, 2 * off.den).reduced()
        }
    };
    let clap = CleanAperture::new(
        fraction(
            i64::from(c.clean_aperture_width_n),
            c.clean_aperture_width_d,
        ),
        fraction(
            i64::from(c.clean_aperture_height_n),
            c.clean_aperture_height_d,
        ),
        offset(c.horiz_off_n, c.horiz_off_d, described.0, output.0),
        offset(c.vert_off_n, c.vert_off_d, described.1, output.1),
    );
    clap.is_valid().then_some(clap)
}

/// The track matrix followed by the movie matrix (ISO/IEC 14496-12
/// §6.2.2). `None` for the identity, which is what a header with
/// nothing to say stores, and for a matrix that collapses the picture
/// (a header left all zero).
fn display_matrix(track: &[i32; 9], movie: Option<&[i32; 9]>) -> Option<DisplayMatrix> {
    let usable = |m: &[i32; 9]| {
        let singular = i64::from(m[0]) * i64::from(m[4]) == i64::from(m[1]) * i64::from(m[3]);
        (!singular && m[8] != 0).then(|| DisplayMatrix::from_fixed(*m))
    };
    let m = match (usable(track), movie.and_then(usable)) {
        (Some(t), Some(m)) => t.then(m),
        (Some(m), None) | (None, Some(m)) => m,
        (None, None) => return None,
    };
    (!m.is_identity()).then_some(m)
}
