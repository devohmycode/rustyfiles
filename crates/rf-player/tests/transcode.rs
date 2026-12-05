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

/// The delay of `got` behind `want` (up to `max` samples) that matches them best, and the signal-to-noise ratio there, in dB.
fn aligned_snr(want: &[i16], got: &[i16], max: usize, from: usize, len: usize) -> (usize, f64) {
    let mut best = (0, f64::MAX);
    for delay in 0..max {
        let err: f64 = (from..from + len).map(|i| (f64::from(got[i + delay]) - f64::from(want[i])).powi(2)).sum();
        if err < best.1 {
            best = (delay, err);
        }
    }
    let signal: f64 = (from..from + len).map(|i| f64::from(want[i]).powi(2)).sum();
    (best.0, 10.0 * (signal / best.1.max(1e-9)).log10())
}

#[test]
fn a_wav_becomes_an_mp3_that_sounds_the_same() {
    let dir = folder("mp3");
    let wav = dir.join("tone.wav");
    let ints = tone_wav(&wav, 44_100);
    let mp3 = sound(&wav, AudioFormat::Mp3, &AudioOptions::default()).unwrap();
    assert_eq!(mp3, dir.join("tone.mp3"));
    // 256 kbit/s for a second, and the frames that carry the end
    let size = std::fs::metadata(&mp3).unwrap().len();
    assert!((32_000..40_000).contains(&size), "{size} bytes");
    let (rate, back) = decoded(&mp3);
    assert_eq!((rate, back.len()), (44_100, 2));
    // the encoder's delay and the frame it ends on: a little longer, never shorter
    assert!(back[0].len() >= ints[0].len() && back[0].len() <= ints[0].len() + 3 * 1152, "{} samples", back[0].len());
    for c in 0..2 {
        // (looked for from 900 samples on: a tone repeats itself, the 660 Hz one every 735 samples, and would match there too)
        let (delay, snr) = aligned_snr(&ints[c], &back[c][900..], 400, 10_000, 4000);
        assert!((100..300).contains(&delay), "channel {c}: delay {}", delay + 900);
        assert!(snr > 40.0, "channel {c}: {snr:.1} dB");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Half a second of silence, then a tenth of a second of loud noise, then silence: a 16-bit stereo WAV file at `path`, one
/// second long at 44.1 kHz. Gives the samples of the left channel.
fn burst_wav(path: &Path, at: usize) -> Vec<i16> {
    let mut seed = 0x2545_f491u32;
    let ints: Vec<i16> = (0..44_100)
        .map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            if (at..at + 4410).contains(&i) { ((seed >> 16) as i16) / 2 } else { 0 }
        })
        .collect();
    let floats: Vec<f32> = ints.iter().map(|s| f32::from(*s) / 32768.0).collect();
    let mut w = AudioWriter::new(AudioFormat::Wav, AudioShape { rate: 44_100, channels: 2 }, &AudioOptions::default()).unwrap();
    w.push(&[&floats, &floats]).unwrap();
    std::fs::write(path, w.finish().unwrap()).unwrap();
    ints
}

#[test]
fn an_attack_is_not_heard_ahead_of_itself() {
    // A sharp attack after silence (castanets, a drum): a long block spreads the noise of the attack over the 26 ms of the block,
    // ahead of the attack, where the silence hides nothing (pre-echo). Short blocks keep it to a few milliseconds.
    let dir = folder("pre-echo");
    let wav = dir.join("burst.wav");
    let at = 22_050;
    let ints = burst_wav(&wav, at);
    let mp3 = sound(&wav, AudioFormat::Mp3, &AudioOptions { bitrate_kbps: 128, ..AudioOptions::default() }).unwrap();
    let (_, back) = decoded(&mp3);
    // (every MP3 decodes 1057 samples late: one granule of the MDCT and the two filterbanks)
    let late = 1057;
    let power = |s: &[i16], from: usize, to: usize| s[from..to].iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / (to - from) as f64;
    let burst = power(&ints, at, at + 4410);
    // what is heard over the 16 ms that end 7 ms before the attack (nearer, the synthesis filterbank spreads any noise of the
    // attack's subbands over 6 ms ahead of it, in every MP3; and the ear does not hear it, an attack masks a little of what comes
    // just before). Long blocks only, this is 34 dB under the attack; with short blocks, 63 dB.
    let ahead = power(&back[0], at + late - 1000, at + late - 300);
    let db = 10.0 * (ahead.max(1e-9) / burst).log10();
    assert!(db < -50.0, "the noise ahead of the attack is {db:.1} dB under it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rate_mp3_does_not_have_is_resampled_to_one_it_has() {
    let dir = folder("mp3-96k");
    let wav = dir.join("tone.wav");
    tone_wav(&wav, 96_000);
    let mp3 = sound(&wav, AudioFormat::Mp3, &AudioOptions::default()).unwrap();
    let m = open(&mp3).unwrap();
    assert_eq!(m.info().audio_streams[0].sample_rate, 48_000);
    assert!((m.duration() - 1.0).abs() < 0.1, "{} s", m.duration());
    let _ = std::fs::remove_dir_all(&dir);
}
