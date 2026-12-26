//! `CodecParameters::geometry` of a video stream: the track and movie
//! header matrices (ISO/IEC 14496-12 §6.2.2, §8.3.2) and the `pasp`,
//! `clap` and `fiel` sample-description extensions.

#![cfg(feature = "registry")]

mod common;

use std::io::Cursor;

use common::*;
use oxideav_core::geometry::{DisplayOrientation, FieldOrder};
use oxideav_core::{CodecParameters, Demuxer, Rational, ReadSeek};
use oxideav_mov::MovDemuxer;

const IDENTITY: [i32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];

/// The matrix a phone held upright stores with its landscape sensor
/// picture: x' = height - y, y' = x — a clockwise quarter turn.
const fn quarter_turn_cw(height: i32) -> [i32; 9] {
    let h = height << 16;
    [0, 0x10000, 0, -0x10000, 0, 0, h, 0, 0x4000_0000]
}

fn put_matrix(body: &mut [u8], at: usize, m: &[i32; 9]) {
    let (slots, _) = body[at..at + 36].as_chunks_mut::<4>();
    for (slot, v) in slots.iter_mut().zip(m) {
        *slot = v.to_be_bytes();
    }
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn atom(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    push_atom(&mut out, *fourcc, body);
    out
}

/// A movie of one `w` × `h` picture in a track of `track` pixels.
fn movie(
    (w, h): (u16, u16),
    track: (u32, u32),
    track_matrix: &[i32; 9],
    movie_matrix: &[i32; 9],
    extensions: &[u8],
) -> Vec<u8> {
    let mut out = atom(b"ftyp", b"qt  \0\0\0\0qt  ");
    let data_at = out.len() as u32 + 8;
    out.extend(atom(b"mdat", b"PAYLOAD!"));
    let mut mvhd = build_mvhd(600, 30);
    put_matrix(&mut mvhd, 36, movie_matrix);
    let mut tkhd = build_tkhd(1, 30, track.0, track.1);
    put_matrix(&mut tkhd, 40, track_matrix);
    let stbl = [
        atom(b"stsd", &build_stsd_video(b"mp4v", w, h, extensions)),
        atom(b"stts", &build_stts_single(1, 30)),
        atom(b"stsc", &build_stsc_single(1)),
        atom(b"stsz", &build_stsz_constant(8, 1)),
        atom(b"stco", &build_stco_single(data_at)),
    ]
    .concat();
    let minf = [atom(b"vmhd", &build_vmhd()), atom(b"stbl", &stbl)].concat();
    let mdia = [
        atom(b"mdhd", &build_mdhd(600, 30)),
        atom(b"hdlr", &build_hdlr(b"mhlr", b"vide")),
        atom(b"minf", &minf),
    ]
    .concat();
    let trak = [atom(b"tkhd", &tkhd), atom(b"mdia", &mdia)].concat();
    let moov = [atom(b"mvhd", &mvhd), atom(b"trak", &trak)].concat();
    out.extend(atom(b"moov", &moov));
    out
}

fn params(bytes: Vec<u8>) -> CodecParameters {
    let input: Box<dyn ReadSeek> = Box::new(Cursor::new(bytes));
    let d = MovDemuxer::open(input).expect("open");
    d.streams()[0].params.clone()
}

#[test]
fn an_ordinary_movie_says_nothing() {
    let p = params(movie((640, 480), (640, 480), &IDENTITY, &IDENTITY, &[]));
    assert!(p.geometry.is_unspecified(), "{:?}", p.geometry);
    // Headers left all zero state no matrix either.
    let p = params(movie((640, 480), (640, 480), &[0; 9], &[0; 9], &[]));
    assert!(p.geometry.is_unspecified(), "{:?}", p.geometry);
}

#[test]
fn upright_phone_clip_is_turned_clockwise() {
    let turn = quarter_turn_cw(1080);
    let p = params(movie((1920, 1080), (1920, 1080), &turn, &IDENTITY, &[]));
    assert_eq!(
        p.geometry.orientation(),
        Some(DisplayOrientation::rotated_cw(1))
    );
    assert_eq!(p.display_size(), Some((1080, 1920)));
    assert_eq!(p.geometry.display_matrix.unwrap().to_fixed(), turn);
    // The movie matrix applies after the track's.
    let p = params(movie((1920, 1080), (1920, 1080), &turn, &turn, &[]));
    assert_eq!(p.geometry.orientation().unwrap().degrees_cw(), 180);
}

/// `ffprobe` states a rotation counter-clockwise: the same file reads
/// as -90 there and as a clockwise quarter turn here.
#[test]
fn rotation_direction_matches_ffprobe() {
    let bytes = movie((64, 32), (64, 32), &quarter_turn_cw(32), &IDENTITY, &[]);
    let path = std::env::temp_dir().join(format!("oxideav-mov-rot-{}.mov", std::process::id()));
    std::fs::write(&path, &bytes).unwrap();
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "quiet", "-show_entries", "stream_side_data=rotation"])
        .args(["-of", "csv=p=0"])
        .arg(&path)
        .output();
    let _ = std::fs::remove_file(&path);
    let Ok(out) = out else {
        eprintln!("skip: no ffprobe on the PATH");
        return;
    };
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "-90");
    let turned = params(bytes).geometry.orientation().unwrap();
    assert_eq!(turned.degrees_cw(), 90);
}

#[test]
fn pixel_aspect_from_pasp_else_from_the_track_size() {
    let pasp = atom(b"pasp", &words(&[64, 45]));
    let p = params(movie((720, 576), (1024, 576), &IDENTITY, &IDENTITY, &pasp));
    assert_eq!(p.geometry.pixel_aspect, Some(Rational::new(64, 45)));
    assert_eq!(p.display_size(), Some((1024, 576)));
    let p = params(movie((720, 576), (1024, 576), &IDENTITY, &IDENTITY, &[]));
    assert_eq!(p.geometry.pixel_aspect, Some(Rational::new(64, 45)));
    let p = params(movie((720, 576), (0, 0), &IDENTITY, &IDENTITY, &[]));
    assert_eq!(p.geometry.pixel_aspect, None);
}

#[test]
fn clean_aperture_and_field_order() {
    let clap = words(&[1920, 1, 1080, 1, 0, 1, (-4i32) as u32, 1]);
    let extensions = [atom(b"clap", &clap), atom(b"fiel", &[2, 6])].concat();
    let size = (1920, 1080);
    let p = params(movie((1920, 1088), size, &IDENTITY, &IDENTITY, &extensions));
    let rect = p.geometry.clean_aperture.unwrap().rect_in(1920, 1088);
    assert_eq!(rect.unwrap().to_integer(), Some((0, 0, 1920, 1080)));
    assert_eq!(p.geometry.field_order, FieldOrder::BottomFirst);
    assert_eq!(p.geometry.pixel_aspect, None);
    // A zero denominator is not an aperture.
    let clap = atom(b"clap", &words(&[1920, 0, 1080, 1, 0, 1, 0, 1]));
    let p = params(movie((1920, 1088), size, &IDENTITY, &IDENTITY, &clap));
    assert_eq!(p.geometry.clean_aperture, None);
}
