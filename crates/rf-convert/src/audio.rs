//! Step 2: sound files. As with pictures, DECODING is the platform's (on Windows the player's engine, `rf_player`, which reads
//! every sound file DirectLook plays): the sound arrives here as 32-bit float samples, one slice a channel, between -1 and 1. This
//! is the writing.
//!
//! Every target is code of ours in pure Rust: WAV here, MP3 by our own encoder (`mp3.rs`), FLAC and AAC by FilmCraft's encoders
//! (the same family as the decoders rustyfiles plays with), and the AAC in an MPEG-4 file (`.m4a`) by FilmCraft's MP4 writer.
//! There is no Opus or Vorbis target yet.
//!
//! What it does not do yet, on purpose:
//! * tags (title, artist, cover) are not carried over;
//! * M4A takes mono, stereo and 5.1 only (the channel layouts AAC names the same way as WAV does), MP3 mono and stereo;
//! * MP3 and M4A take the rates their formats have: another one is asked of the platform at [`AudioFormat::rate_for`];
//! * an MP3 starts with the encoder's delay (about 25 ms of silence): no gapless tag is written;
//! * the result is made in memory, then written: a sound file of hours wants several hundred MB of it.

use std::io::Cursor;

use anyhow::{Context, bail, ensure};

/// A sound format the converter writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioFormat {
    Mp3,
    /// AAC in an MPEG-4 audio file: what phones and music apps play everywhere.
    M4a,
    Flac,
    Wav,
}

impl AudioFormat {
    /// Every target, in the order the interface shows them: the one asked for most first.
    pub const ALL: [AudioFormat; 4] = [Self::Mp3, Self::M4a, Self::Flac, Self::Wav];

    /// The extension a file of this format gets, without the dot.
    pub fn ext(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Flac => "flac",
            Self::Wav => "wav",
        }
    }

    /// The name in the interface (a format's name is the same in every language).
    pub fn label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3",
            Self::M4a => "M4A (AAC)",
            Self::Flac => "FLAC",
            Self::Wav => "WAV",
        }
    }

    /// The format a file with this extension (lower case, no dot) IS, when it is one of the targets. (An `.m4a` holding Apple
    /// Lossless counts as M4A: a file's name is all the menu reads.)
    pub fn of_ext(ext: &str) -> Option<Self> {
        Some(match ext {
            "mp3" => Self::Mp3,
            "m4a" => Self::M4a,
            "flac" => Self::Flac,
            "wav" | "wave" => Self::Wav,
            _ => return None,
        })
    }

    /// Whether the format throws sound away to be small ([`AudioOptions::bitrate_kbps`] matters for these only).
    pub fn lossy(self) -> bool {
        matches!(self, Self::Mp3 | Self::M4a)
    }

    /// The sample rate to write a sound of `rate` at: its own, or for a format that does not have it, the nearest one it has of
    /// the same family (44.1 kHz for 22.05 or 88.2, 48 kHz for 96). The platform resamples to it.
    pub fn rate_for(self, rate: u32) -> u32 {
        let family = if rate.is_multiple_of(11_025) { 44_100 } else { 48_000 };
        match self {
            Self::Mp3 if crate::mp3::RATES.contains(&rate) => rate,
            Self::Mp3 => family,
            Self::M4a if filmcraft_aac::sample_rate_index(rate).is_some() => rate,
            Self::M4a => family,
            Self::Flac | Self::Wav => rate,
        }
    }
}

/// The extensions (lower case, no dot) of sound files the converter takes, beside the targets' own: what the player's engine
/// decodes (FilmCraft's `AUDIO_EXTENSIONS`, less `bwf`, a WAV under another name that is taken too).
const OTHER_SOUNDS: &[&str] = &["mp2", "aac", "ogg", "opus", "aif", "aiff", "bwf"];

/// Whether a file with this extension (lower case, no dot) is a sound file the converter takes.
pub fn is_audio(ext: &str) -> bool {
    AudioFormat::of_ext(ext).is_some() || OTHER_SOUNDS.contains(&ext)
}

/// The targets to offer for a selection of files with these extensions (lower case, no dot), by the rules of
/// [`crate::picture_targets`]: nothing when one file is no sound file, and not the format that every file already is.
pub fn audio_targets<'a>(exts: impl IntoIterator<Item = &'a str>) -> Vec<AudioFormat> {
    let mut all_are: Option<Option<AudioFormat>> = None;
    for ext in exts {
        if !is_audio(ext) {
            return Vec::new();
        }
        let this = AudioFormat::of_ext(ext);
        all_are = Some(match all_are {
            None => this,
            Some(so_far) if so_far == this => so_far,
            Some(_) => None,
        });
    }
    let Some(all_are) = all_are else { return Vec::new() };
    AudioFormat::ALL.into_iter().filter(|f| Some(*f) != all_are).collect()
}

/// How a sound is written.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioOptions {
    /// The MP3 and AAC bit rate for two channels, in kbit/s (one channel gets half, 5.1 three times as much). 256 is what music
    /// stores sell.
    pub bitrate_kbps: u32,
    /// The sample size of WAV and FLAC: 16, or 24 for a source that has more than 16 bits (the platform says).
    pub bits: u8,
}

impl Default for AudioOptions {
    fn default() -> Self {
        Self { bitrate_kbps: 256, bits: 16 }
    }
}

/// What the sound is: its rate and how many channels (in WAV order: L R C LFE Ls Rs for 5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioShape {
    pub rate: u32,
    pub channels: usize,
}

/// A sound file being written: [`AudioWriter::push`] the samples as they are decoded, then [`AudioWriter::finish`] gives the
/// whole file.
pub struct AudioWriter {
    shape: AudioShape,
    inner: Inner,
}

enum Inner {
    /// The samples, already as the file's integers.
    Wav { bits: u8, data: Vec<u8> },
    Flac { enc: Box<filmcraft_flac::Encoder>, bits: u8, out: Vec<u8> },
    Mp3 { enc: Box<crate::mp3::Mp3Encoder>, out: Vec<u8> },
    M4a { enc: Box<filmcraft_aac::Encoder>, units: Vec<Vec<u8>> },
}

/// The samples of `channel` as integers of `bits`: the float scale is 2^(bits-1), so that a 16-bit source decoded to float comes
/// back exactly as it was. Out of range is clipped.
fn to_int(channel: &[f32], bits: u8) -> impl Iterator<Item = i32> + '_ {
    let scale = (1i64 << (bits - 1)) as f32;
    let (lo, hi) = (-(1i64 << (bits - 1)) as f32, ((1i64 << (bits - 1)) - 1) as f32);
    channel.iter().map(move |s| (s * scale).round().clamp(lo, hi) as i32)
}

/// AAC's channel order from WAV's: 5.1 goes from L R C LFE Ls Rs to C L R Ls Rs LFE (as FilmCraft's own exports do).
const AAC_51: [usize; 6] = [2, 0, 1, 4, 5, 3];

impl AudioWriter {
    pub fn new(format: AudioFormat, shape: AudioShape, options: &AudioOptions) -> anyhow::Result<Self> {
        ensure!(shape.rate > 0, "the sound has no sample rate");
        ensure!((1..=8).contains(&shape.channels), "{} channels: 1 to 8 can be written", shape.channels);
        let bits = if options.bits > 16 { 24 } else { 16 };
        let inner = match format {
            AudioFormat::Wav => Inner::Wav { bits, data: Vec::new() },
            AudioFormat::Flac => {
                let enc = filmcraft_flac::Encoder::new(filmcraft_flac::EncoderConfig::new(shape.rate, shape.channels as u8, bits)).map_err(|e| anyhow::anyhow!("FLAC: {e}"))?;
                let out = enc.header();
                Inner::Flac { enc: Box::new(enc), bits, out }
            }
            AudioFormat::Mp3 => Inner::Mp3 { enc: Box::new(crate::mp3::Mp3Encoder::new(shape.rate, shape.channels, options.bitrate_kbps)?), out: Vec::new() },
            AudioFormat::M4a => {
                if !matches!(shape.channels, 1 | 2 | 6) {
                    bail!("M4A takes mono, stereo or 5.1 sound, not {} channels: FLAC or WAV keeps them", shape.channels);
                }
                ensure!(filmcraft_aac::sample_rate_index(shape.rate).is_some(), "AAC has no {} Hz rate: FLAC or WAV keeps it", shape.rate);
                let per_pair = options.bitrate_kbps.clamp(64, 320) * 1000;
                let rate = match shape.channels {
                    1 => per_pair / 2,
                    2 => per_pair,
                    _ => per_pair * 3,
                };
                let enc = filmcraft_aac::Encoder::new(filmcraft_aac::EncoderConfig::cbr(shape.rate, shape.channels, rate)).map_err(|e| anyhow::anyhow!("AAC: {e}"))?;
                Inner::M4a { enc: Box::new(enc), units: Vec::new() }
            }
        };
        Ok(Self { shape, inner })
    }

    /// The next samples: one slice a channel, all of the same length.
    pub fn push(&mut self, planar: &[&[f32]]) -> anyhow::Result<()> {
        ensure!(planar.len() == self.shape.channels, "{} channels given to a writer of {}", planar.len(), self.shape.channels);
        let n = planar.first().map_or(0, |c| c.len());
        ensure!(planar.iter().all(|c| c.len() == n), "the channels are not of the same length");
        match &mut self.inner {
            Inner::Wav { bits, data } => {
                let bytes = usize::from(*bits / 8);
                let ints: Vec<Vec<i32>> = planar.iter().map(|c| to_int(c, *bits).collect()).collect();
                data.reserve(n * planar.len() * bytes);
                for i in 0..n {
                    for c in &ints {
                        data.extend_from_slice(&c[i].to_le_bytes()[..bytes]);
                    }
                }
            }
            Inner::Flac { enc, bits, out } => {
                let ints: Vec<Vec<i32>> = planar.iter().map(|c| to_int(c, *bits).collect()).collect();
                let refs: Vec<&[i32]> = ints.iter().map(Vec::as_slice).collect();
                out.extend(enc.encode(&refs).map_err(|e| anyhow::anyhow!("FLAC: {e}"))?);
            }
            Inner::Mp3 { enc, out } => out.extend(enc.encode(planar)),
            Inner::M4a { enc, units } => {
                let ordered: Vec<&[f32]> = if planar.len() == 6 { AAC_51.iter().map(|&c| planar[c]).collect() } else { planar.to_vec() };
                units.extend(enc.encode(&ordered));
            }
        }
        Ok(())
    }

    /// The whole file.
    pub fn finish(self) -> anyhow::Result<Vec<u8>> {
        let AudioShape { rate, channels } = self.shape;
        match self.inner {
            Inner::Wav { bits, data } => wav(rate, channels, bits, &data),
            Inner::Flac { mut enc, out: mut file, .. } => {
                file.extend(enc.finish());
                // (the sizes and the MD5 are only known now: they go into the STREAMINFO the header left for them)
                let at = filmcraft_flac::STREAMINFO_OFFSET as usize;
                file.get_mut(at..at + 34).context("the FLAC header is shorter than its STREAMINFO")?.copy_from_slice(&enc.streaminfo());
                Ok(file)
            }
            Inner::Mp3 { mut enc, mut out } => {
                out.extend(enc.finish());
                // (the number of frames and of bytes are only known now: they go into the Info frame the stream begins with)
                enc.info(&mut out);
                Ok(out)
            }
            Inner::M4a { mut enc, mut units } => {
                units.extend(enc.flush());
                ensure!(!units.is_empty(), "the sound is empty");
                m4a(&enc, rate, channels, &units)
            }
        }
    }
}

/// A WAV file of `data` (interleaved little-endian samples of `bits`). Plain PCM for 16-bit mono or stereo, which every program
/// reads; WAVE_FORMAT_EXTENSIBLE for more bits or channels, as the format asks.
fn wav(rate: u32, channels: usize, bits: u8, data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let data_len = u32::try_from(data.len()).ok().filter(|n| *n <= u32::MAX - 80).context("the sound is too long for a WAV file (4 GB): choose FLAC")?;
    let extensible = channels > 2 || bits > 16;
    let block = channels as u16 * u16::from(bits / 8);
    let fmt_len: u32 = if extensible { 40 } else { 16 };
    let mut out = Vec::with_capacity(data.len() + 80);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(4 + 8 + fmt_len + 8 + data_len + (data_len & 1)).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&fmt_len.to_le_bytes());
    out.extend_from_slice(&(if extensible { 0xFFFEu16 } else { 1 }).to_le_bytes());
    out.extend_from_slice(&(channels as u16).to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&u16::from(bits).to_le_bytes());
    if extensible {
        // cbSize, valid bits, the speakers (the usual ones for the count, in WAV order), and the PCM sub-format GUID
        out.extend_from_slice(&22u16.to_le_bytes());
        out.extend_from_slice(&u16::from(bits).to_le_bytes());
        let mask: u32 = match channels {
            1 => 0x4,
            2 => 0x3,
            6 => 0x3F,
            8 => 0x63F,
            n => (1u32 << n) - 1,
        };
        out.extend_from_slice(&mask.to_le_bytes());
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(data);
    if data_len & 1 == 1 {
        out.push(0);
    }
    Ok(out)
}

/// The AAC access units in an MPEG-4 audio file, the encoder's delay taken off by an edit list (players then start on the first
/// sample of the sound, not on the encoder's silence).
fn m4a(enc: &filmcraft_aac::Encoder, rate: u32, channels: usize, units: &[Vec<u8>]) -> anyhow::Result<Vec<u8>> {
    use filmcraft_isobmff::{Brand, Mp4Writer, SampleEntry, TrackConfig, WriteSample, WriterOptions};
    let mut mux = Mp4Writer::new(Cursor::new(Vec::new()), WriterOptions::new(Brand::Mp4)).context("MP4 writer")?;
    let mut track = TrackConfig::new(SampleEntry::aac(enc.audio_specific_config(), channels as u32, rate), rate);
    track.media_start = Some(i64::from(enc.priming_samples()));
    let track = mux.add_track(track).context("MP4 track")?;
    for au in units {
        mux.write_sample(track, WriteSample { data: au, duration: 1024, composition_offset: 0, is_sync: true }).context("MP4 sample")?;
    }
    Ok(mux.finish().context("MP4 writer")?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `secs` of a 440 Hz tone on the left and 660 Hz on the right, at half volume.
    fn tone(rate: u32, secs: f32) -> Vec<Vec<f32>> {
        let n = (rate as f32 * secs) as usize;
        let wave = |hz: f32| (0..n).map(|i| (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 0.5).collect::<Vec<f32>>();
        vec![wave(440.0), wave(660.0)]
    }

    fn write(format: AudioFormat, shape: AudioShape, planar: &[Vec<f32>], options: &AudioOptions) -> Vec<u8> {
        let mut w = AudioWriter::new(format, shape, options).unwrap_or_else(|e| panic!("{}: {e:#}", format.label()));
        // in pieces of a tenth of a second, as the platform hands them over
        let step = (shape.rate / 10) as usize;
        let n = planar[0].len();
        for start in (0..n).step_by(step) {
            let end = (start + step).min(n);
            let refs: Vec<&[f32]> = planar.iter().map(|c| &c[start..end]).collect();
            w.push(&refs).unwrap();
        }
        w.finish().unwrap()
    }

    #[test]
    fn a_selection_gets_sound_targets_only_when_every_file_is_a_sound() {
        assert!(audio_targets([]).is_empty());
        assert!(audio_targets(["mp3", "png"]).is_empty(), "one file that is no sound: no entry");
        assert_eq!(AudioFormat::Mp3.rate_for(96_000), 48_000);
        assert_eq!(AudioFormat::Mp3.rate_for(22_050), 44_100);
        assert_eq!(AudioFormat::Mp3.rate_for(32_000), 32_000);
        assert_eq!(AudioFormat::M4a.rate_for(192_000), 48_000);
        assert_eq!(AudioFormat::M4a.rate_for(96_000), 96_000);
        assert_eq!(AudioFormat::Flac.rate_for(192_000), 192_000);
        assert_eq!(audio_targets(["flac", "ogg", "opus"]), AudioFormat::ALL);
        assert!(!audio_targets(["mp3"]).contains(&AudioFormat::Mp3), "MP3 to MP3 is not offered");
        let flacs = audio_targets(["flac", "flac"]);
        assert!(!flacs.contains(&AudioFormat::Flac), "FLAC to FLAC is not a conversion");
        assert_eq!(flacs.len(), AudioFormat::ALL.len() - 1);
        assert!(audio_targets(["wav", "flac"]).contains(&AudioFormat::Wav));
        // pictures and sounds are told apart
        assert!(crate::picture_targets(["mp3"]).is_empty());
        assert!(audio_targets(["jpg"]).is_empty());
    }

    #[test]
    fn a_16_bit_wav_holds_the_samples_exactly() {
        let shape = AudioShape { rate: 44_100, channels: 2 };
        // samples a 16-bit source gives: whole steps of 1/32768, the extremes among them
        let left: Vec<f32> = (-5i32..5).map(|i| i as f32 / 32768.0).chain([-1.0, 32767.0 / 32768.0]).collect();
        let right: Vec<f32> = left.iter().rev().copied().collect();
        let bytes = write(AudioFormat::Wav, shape, &[left.clone(), right], &AudioOptions::default());
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), 1, "plain PCM");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize, bytes.len() - 8);
        let data = &bytes[44..];
        assert_eq!(data.len(), left.len() * 4);
        let first_left = i16::from_le_bytes([data[0], data[1]]);
        assert_eq!(first_left, -5);
        let last_left = i16::from_le_bytes([data[data.len() - 4], data[data.len() - 3]]);
        assert_eq!(last_left, 32767);
    }

    #[test]
    fn more_bits_or_channels_make_an_extensible_wav() {
        let planar = vec![vec![0.25f32; 100]; 6];
        let bytes = write(AudioFormat::Wav, AudioShape { rate: 48_000, channels: 6 }, &planar, &AudioOptions { bits: 24, ..Default::default() });
        assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), 0xFFFE);
        assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 6);
        assert_eq!(u16::from_le_bytes([bytes[34], bytes[35]]), 24);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 0x3F, "5.1 speakers");
        assert_eq!(&bytes[60..64], b"data");
        assert_eq!(bytes.len(), 68 + 100 * 6 * 3);
    }

    #[test]
    fn flac_is_smaller_than_wav_and_says_how_long_it_is() {
        let shape = AudioShape { rate: 48_000, channels: 2 };
        let planar = tone(48_000, 1.0);
        let wav = write(AudioFormat::Wav, shape, &planar, &AudioOptions::default());
        let flac = write(AudioFormat::Flac, shape, &planar, &AudioOptions::default());
        assert_eq!(&flac[..4], b"fLaC");
        assert!(flac.len() < wav.len() / 2, "FLAC {} bytes, WAV {}", flac.len(), wav.len());
        // STREAMINFO: 20 bits of rate, 3 of channels - 1, 5 of bits - 1, then 36 bits of total samples
        let si = &flac[8..42];
        let rate = (u32::from(si[10]) << 12) | (u32::from(si[11]) << 4) | (u32::from(si[12]) >> 4);
        let channels = ((si[12] >> 1) & 0x07) + 1;
        let total = ((u64::from(si[13]) & 0x0F) << 32) | u64::from(u32::from_be_bytes(si[14..18].try_into().unwrap()));
        assert_eq!((rate, channels, total), (48_000, 2, 48_000));
        assert!(si[18..34].iter().any(|b| *b != 0), "the MD5 was filled in");
    }

    #[test]
    fn m4a_is_an_mpeg4_file_with_one_aac_track_of_the_sounds_length() {
        let shape = AudioShape { rate: 44_100, channels: 2 };
        let planar = tone(44_100, 2.0);
        let bytes = write(AudioFormat::M4a, shape, &planar, &AudioOptions::default());
        assert_eq!(&bytes[4..8], b"ftyp");
        let file = filmcraft_isobmff::open(bytes.clone()).expect("our M4A reads back");
        assert_eq!(file.tracks.len(), 1);
        // two seconds at 256 kbit/s: about 64 KB
        assert!((40_000..100_000).contains(&bytes.len()), "{} bytes", bytes.len());
    }

    #[test]
    fn what_a_target_cannot_hold_is_refused_with_the_way_out() {
        let three = AudioShape { rate: 48_000, channels: 3 };
        let e = AudioWriter::new(AudioFormat::M4a, three, &AudioOptions::default()).err().unwrap();
        assert!(format!("{e}").contains("FLAC or WAV"));
        assert!(AudioWriter::new(AudioFormat::Flac, three, &AudioOptions::default()).is_ok());
        let odd = AudioShape { rate: 192_000, channels: 2 };
        assert!(AudioWriter::new(AudioFormat::M4a, odd, &AudioOptions::default()).is_err(), "AAC stops at 96 kHz");
        assert!(AudioWriter::new(AudioFormat::Wav, AudioShape { rate: 0, channels: 2 }, &AudioOptions::default()).is_err());
        let mut w = AudioWriter::new(AudioFormat::Wav, AudioShape { rate: 8000, channels: 2 }, &AudioOptions::default()).unwrap();
        assert!(w.push(&[&[0.0; 4]]).is_err(), "one channel given to a stereo writer");
        assert!(w.push(&[&[0.0; 4], &[0.0; 3]]).is_err(), "channels of different lengths");
    }
}
