//! The converter's sound files, end to end: a file written, decoded by the player's engine, converted, and the result read back.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use rf_convert::{AudioFormat, AudioOptions, AudioShape, AudioWriter};
use rf_player::open;
use rf_player::transcode::{sound, sounds};

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name)
}

/// A folder of this test's own.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rf-player-transcode-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One second of a 16-bit stereo tone as a WAV file at `path`; gives the samples as the integers written.
fn tone_wav(path: &Path, rate: u32) -> Vec<Vec<i16>> {
    let n = rate as usize;
    let ints: Vec<Vec<i16>> = [440.0f32, 660.0]
        .iter()
        .map(|hz| (0..n).map(|i| ((i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 12_000.0).round() as i16).collect())
        .collect();
    let floats: Vec<Vec<f32>> = ints.iter().map(|c| c.iter().map(|s| f32::from(*s) / 32768.0).collect()).collect();
    let mut w = AudioWriter::new(AudioFormat::Wav, AudioShape { rate, channels: 2 }, &AudioOptions::default()).unwrap();
    w.push(&[&floats[0], &floats[1]]).unwrap();
    std::fs::write(path, w.finish().unwrap()).unwrap();
    ints
}

/// Every sample of `path` as the player's engine decodes it, one list a channel, as 16-bit integers.
fn decoded(path: &Path) -> (u32, Vec<Vec<i16>>) {
    let m = open(path).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
    let s = &m.info().audio_streams[0];
    let (rate, ch) = (s.sample_rate, s.channels as usize);
    let n = (m.duration() * f64::from(rate)).round() as usize;
    let inter = m.audio(0, n, rate).unwrap();
    let chans = (0..ch).map(|c| (0..n).map(|i| (inter[i * ch + c] * 32768.0).round() as i16).collect()).collect();
    (rate, chans)
}

#[test]
fn wav_to_flac_and_back_keeps_every_sample() {
    let dir = folder("lossless");
    let wav = dir.join("tone.wav");
    let ints = tone_wav(&wav, 44_100);
    let before = std::fs::read(&wav).unwrap();
    let flac = sound(&wav, AudioFormat::Flac, &AudioOptions::default()).unwrap();
    assert_eq!(flac, dir.join("tone.flac"));
    assert_eq!(std::fs::read(&wav).unwrap(), before, "the original is not touched");
    assert!(std::fs::metadata(&flac).unwrap().len() < before.len() as u64, "FLAC is smaller");
    let (rate, back) = decoded(&flac);
    assert_eq!(rate, 44_100);
    assert_eq!(back, ints, "FLAC is without loss");
    // and back to WAV, next to the first one: a new name, the original kept
    let wav2 = sound(&flac, AudioFormat::Wav, &AudioOptions::default()).unwrap();
    assert_eq!(wav2, dir.join("tone (2).wav"));
    assert_eq!(decoded(&wav2).1, ints);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_mp3_becomes_an_m4a_of_the_same_length() {
    let dir = folder("m4a");
    let mp3 = dir.join("silent.mp3");
    std::fs::copy(data("silent.mp3"), &mp3).unwrap();
    let source_len = open(&mp3).unwrap().duration();
    let m4a = sound(&mp3, AudioFormat::M4a, &AudioOptions::default()).unwrap();
    assert_eq!(m4a, dir.join("silent.m4a"));
    let made = open(&m4a).expect("the M4A opens in the player");
    assert!(made.info().has_audio());
    assert!((made.duration() - source_len).abs() < 0.05, "{} s from {} s", made.duration(), source_len);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_batch_reports_every_file_and_a_broken_one_does_not_stop_the_rest() {
    let dir = folder("batch");
    let wav = dir.join("tone.wav");
    tone_wav(&wav, 48_000);
    let broken = dir.join("broken.mp3");
    std::fs::write(&broken, b"this is no sound").unwrap();
    let calls = AtomicU32::new(0);
    let out = sounds(&[wav.clone(), broken.clone()], AudioFormat::Flac, &AudioOptions::default(), &AtomicBool::new(false), &|done, total, _| {
        assert!(done >= 1 && done <= total && total == 2);
        calls.fetch_add(1, Ordering::Relaxed);
    });
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(out.len(), 2);
    assert!(out[0].result.is_ok());
    assert!(out[1].result.is_err(), "a file that is no sound is an error");
    // cancelled before it began: nothing
    let none = sounds(&[wav], AudioFormat::M4a, &AudioOptions::default(), &AtomicBool::new(true), &|_, _, _| panic!("nothing was to run"));
    assert!(none.is_empty());
    assert!(!dir.join("tone.m4a").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
