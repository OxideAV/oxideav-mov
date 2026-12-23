//! A movie opened through the container registry — the only way in for
//! a player or converter that holds a `dyn Demuxer` — comes out on its
//! presentation timeline: start delays and trims applied, media the
//! edit list leaves out flagged `discard`, `start_time` and the audio
//! trim (`params.gapless`) stated.

#![cfg(feature = "registry")]

use std::io::Cursor;

use oxideav_core::{
    ContainerRegistry, Demuxer, Error, GaplessInfo, NullCodecResolver, Packet, ReadSeek,
};
use oxideav_mov::{FragmentationMode, MovDemuxer, MovMuxer, MuxEdit, MuxSample, MuxTrackKind};

fn open(bytes: Vec<u8>) -> Box<dyn Demuxer> {
    let mut reg = ContainerRegistry::new();
    oxideav_mov::registry::register_containers(&mut reg);
    reg.open_demuxer("mov", Box::new(Cursor::new(bytes)), &NullCodecResolver)
        .expect("open")
}

fn drain(d: &mut dyn Demuxer) -> Vec<Packet> {
    let mut out = Vec::new();
    loop {
        match d.next_packet() {
            Ok(p) => out.push(p),
            Err(Error::Eof) => return out,
            Err(e) => panic!("{e}"),
        }
    }
}

fn samples(n: usize, duration: u32) -> Vec<MuxSample> {
    (0..n)
        .map(|i| {
            MuxSample::default()
                .with_data(vec![i as u8; 8])
                .with_duration(duration)
                .with_keyframe(true)
        })
        .collect()
}

fn audio() -> MuxTrackKind {
    MuxTrackKind::Audio {
        format: *b".mp3",
        channels: 1,
        bits_per_sample: 16,
        sample_rate: 48_000,
    }
}

fn video() -> MuxTrackKind {
    MuxTrackKind::Video {
        format: *b"avc1",
        width: 64,
        height: 48,
    }
}

/// `(pts, discard)` of every packet of a stream.
fn timing(packets: &[Packet], stream: u32) -> Vec<(i64, bool)> {
    packets
        .iter()
        .filter(|p| p.stream_index == stream)
        .map(|p| (p.pts.unwrap(), p.flags.discard))
        .collect()
}

/// Sound that starts 0.3 s into the movie, behind 2112 samples of
/// encoder priming: two whole frames and 64 samples of the third.
fn delayed_sound() -> Vec<u8> {
    let mut m = MovMuxer::new().with_movie_timescale(1000);
    m.add_track(video(), 1000, samples(10, 100), &[]);
    let a = m.add_track(audio(), 48_000, samples(8, 1024), &[]);
    m.set_edit_list(a, &[MuxEdit::empty(300), MuxEdit::segment(100, 2112)])
        .unwrap();
    m.encode_to_vec().unwrap()
}

#[test]
fn start_delay_and_priming_are_applied() {
    let mut d = open(delayed_sound());
    assert_eq!(d.streams()[0].start_time, Some(0));
    // 300 ms of 48 kHz.
    assert_eq!(d.streams()[1].start_time, Some(14_400));
    assert_eq!(
        d.streams()[1].params.gapless,
        GaplessInfo::new()
            .with_priming(2112)
            .with_valid_samples(4800)
    );
    let packets = drain(&mut *d);
    assert_eq!(timing(&packets, 0)[..2], [(0, false), (100, false)]);
    let lead = 14_400 - 2112;
    assert_eq!(
        timing(&packets, 1),
        [
            // Never heard, but the decoder needs them.
            (lead, true),
            (lead + 1024, true),
            // Holds the first 960 presented samples.
            (lead + 2048, false),
            (lead + 3072, false),
            (lead + 4096, false),
            (lead + 5120, false),
            (lead + 6144, false),
            // Starts after the edit's 4800 samples have ended.
            (lead + 7168, true),
        ]
    );
}

/// The typed entry point keeps the media timeline until asked.
#[test]
fn typed_open_is_unchanged() {
    let input: Box<dyn ReadSeek> = Box::new(Cursor::new(delayed_sound()));
    let mut d = MovDemuxer::open(input).unwrap();
    assert_eq!(d.streams()[1].start_time, Some(0));
    assert_eq!(timing(&drain(&mut d), 1)[0], (0, false));
}

/// Without an edit list the packets are the media's own, also those
/// whose composition offset puts them past the declared duration.
#[test]
fn a_track_without_edits_loses_nothing() {
    let mut m = MovMuxer::new().with_movie_timescale(1000);
    let reordered = [200, 400, 100, 100]
        .into_iter()
        .map(|offset| {
            MuxSample::default()
                .with_data(vec![1; 8])
                .with_duration(100)
                .with_keyframe(offset == 200)
                .with_composition_offset(offset)
        })
        .collect();
    m.add_track(video(), 1000, reordered, &[]);
    let mut d = open(m.encode_to_vec().unwrap());
    assert_eq!(d.streams()[0].start_time, Some(200));
    let packets = drain(&mut *d);
    assert_eq!(
        timing(&packets, 0),
        [(200, false), (500, false), (300, false), (400, false)]
    );
}

/// ISO/IEC 14496-12 §8.6.6.1: the edit of a fragmented movie may have a
/// zero duration, "from `media_time` onwards".
#[test]
fn open_ended_edit_of_a_fragmented_movie() {
    let mut m = MovMuxer::new().with_movie_timescale(1000);
    let a = m.add_track(audio(), 48_000, samples(8, 1024), &[]);
    m.set_edit_list(a, &[MuxEdit::segment(0, 1024)]).unwrap();
    let bytes = m
        .with_fragmentation(FragmentationMode::ByFrameCount(4))
        .encode_fragmented_to_vec()
        .unwrap();
    let mut d = open(bytes);
    assert_eq!(d.streams()[0].start_time, Some(0));
    assert_eq!(d.streams()[0].params.gapless.priming, Some(1024));
    let packets = drain(&mut *d);
    let expected: Vec<(i64, bool)> = (0..8).map(|i| (i * 1024 - 1024, i == 0)).collect();
    assert_eq!(timing(&packets, 0), expected);
    // A seek lands on the presentation timeline too.
    assert_eq!(d.seek_to(0, 2048).unwrap(), 2048);
    assert_eq!(d.next_packet().unwrap().pts, Some(2048));
}
