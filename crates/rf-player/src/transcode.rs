//! The converter's sound files: decoded by this player's engine (every format DirectLook plays: MP3, AAC, FLAC, Ogg, Opus, WAV,
//! AIFF...) and written by `rf_convert` next to the original. Nothing is ever replaced.
//!
//! A sound is read a second at a time and handed to the writer as it comes. The source itself is held whole by FilmCraft for the
//! formats it does not stream (MP3, FLAC, Ogg: up to 64 MB a file, `source::WHOLE_FILE_MAX`), so a few files run side by side,
//! not one a core.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use anyhow::Context;
use rayon::prelude::*;
use rf_convert::{AudioFormat, AudioOptions, AudioShape, AudioWriter};

/// One sound file: `source` decoded, written as `format` into the folder it is in. Gives the new file.
pub fn sound(source: &Path, format: AudioFormat, options: &AudioOptions) -> anyhow::Result<PathBuf> {
    let media = crate::open(source)?;
    let info = media.info();
    let stream = info.audio_streams.first().context("the file has no sound")?;
    // (a rate the format does not have is asked of the engine, which resamples: 96 kHz to 48 for MP3)
    let (rate, channels) = (format.rate_for(stream.sample_rate), stream.channels as usize);
    // a source of more than 16 bits keeps them in WAV and FLAC (24); a compressed one has no such number and gets 16
    let options = AudioOptions { bits: if stream.bits_per_sample.is_some_and(|b| b > 16) { 24 } else { options.bits }, ..*options };
    let total = (info.duration.seconds() * f64::from(rate)).round() as i64;
    anyhow::ensure!(total > 0, "the sound is empty");
    let mut writer = AudioWriter::new(format, AudioShape { rate, channels }, &options)?;
    let step = i64::from(rate.max(1));
    let mut at = 0i64;
    while at < total {
        let frames = step.min(total - at) as usize;
        let interleaved = media.audio(at, frames, rate)?;
        let planar = deinterleave(&interleaved, channels, frames);
        let refs: Vec<&[f32]> = planar.iter().map(Vec::as_slice).collect();
        writer.push(&refs)?;
        at += frames as i64;
    }
    let bytes = writer.finish()?;
    let dir = source.parent().ok_or_else(|| anyhow::anyhow!("{} has no folder", source.display()))?;
    Ok(rf_convert::write_new(dir, &rf_convert::target_name(source, format.ext()), &bytes)?)
}

/// `frames` samples of `channels` channels, one after the other, as one list a channel. Samples that are missing at the end read
/// as silence (the engine gives what the file has).
fn deinterleave(interleaved: &[f32], channels: usize, frames: usize) -> Vec<Vec<f32>> {
    let channels = channels.max(1);
    (0..channels).map(|c| (0..frames).map(|i| interleaved.get(i * channels + c).copied().unwrap_or(0.0)).collect()).collect()
}

/// What became of one file of a batch.
pub struct Outcome {
    pub source: PathBuf,
    /// The new file, or why there is none.
    pub result: anyhow::Result<PathBuf>,
}

/// How many sound files are worked on at once (see the top of this file).
fn workers() -> usize {
    (std::thread::available_parallelism().map_or(2, |n| n.get()) / 2).clamp(1, 4)
}

/// Converts `sources` to `format`, a few at a time, as `rf_win::convert::pictures` does pictures: `progress(done, total, name)` as
/// each file ends, `cancel` stops the files not yet begun (one in work is finished), the outcomes in the order of `sources`.
pub fn sounds(sources: &[PathBuf], format: AudioFormat, options: &AudioOptions, cancel: &AtomicBool, progress: &(dyn Fn(u32, u32, &str) + Sync)) -> Vec<Outcome> {
    let total = sources.len() as u32;
    let done = AtomicU32::new(0);
    let run = || {
        sources
            .par_iter()
            .filter_map(|source| {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                // (a decoder that panics on a broken file ends this file, not the batch, where panics unwind)
                let result = std::panic::catch_unwind(|| sound(source, format, options)).unwrap_or_else(|_| Err(anyhow::anyhow!("the file could not be read as sound")));
                let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                progress(done.fetch_add(1, Ordering::Relaxed) + 1, total, &name);
                Some(Outcome { source: source.clone(), result })
            })
            .collect()
    };
    match rayon::ThreadPoolBuilder::new().num_threads(workers().min(sources.len().max(1))).thread_name(|i| format!("convert-sound-{i}")).build() {
        Ok(pool) => pool.install(run),
        Err(_) => run(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_samples_come_apart_by_channel() {
        let planar = deinterleave(&[1.0, -1.0, 2.0, -2.0, 3.0], 2, 3);
        assert_eq!(planar, vec![vec![1.0, 2.0, 3.0], vec![-1.0, -2.0, 0.0]], "the missing last sample is silence");
    }
}
