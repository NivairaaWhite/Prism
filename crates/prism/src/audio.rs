//! Sound without a sound card: decode, mix, and hand the result to a sink.
//!
//! * [`Sound`] is decoded audio: 16-bit PCM, mono or stereo, at its own sample rate, cheap to clone.
//!   [`Sound::decode_wav`] reads WAV files (PCM 8/16/24/32-bit and 32-bit float); a mistake comes back as a located
//!   [`ParseError`] with a `fix:`.
//! * [`Mixer`] plays up to [`MAX_VOICES`] sounds at once into a stereo `f32` stream at [`OUT_RATE`]: volume, pan,
//!   pitch (which also resamples), looping, and two buses ([`Bus::Sfx`], [`Bus::Music`]) under a master volume.
//!   It allocates nothing while it plays.
//! * [`Audio`] is what the engine owns (`engine.audio`): a named bank of sounds, a mixer and an [`AudioSink`].
//!   Each frame the engine calls [`Audio::advance`] with the frame's real time, and the mixer renders exactly that
//!   much audio.
//!
//! **There is no sound card in here.** The default sink, [`NullSink`], throws the audio away; [`WavSink`] writes it
//! to a `.wav` file (`--audio-dump FILE`). A sink for a real device is one small `impl AudioSink` (see
//! `docs/AUDIO.md`). That is on purpose: the audio is computed with plain arithmetic in a fixed order (no clock, no
//! threads, no `f32::sin`), so a headless run produces the same samples on every machine, and `--report` carries a
//! hash of them. A game can be tested for what it *would* play, the same way its frames and its state are.
//!
//! **Audio is presentation.** The simulation never reads it and it is not part of the state hash: a game starts
//! sounds from `Scene::on_update` or `on_physics_event`, and nothing the mixer does can change the world.

use std::io::{self, Seek, SeekFrom, Write};
use std::sync::Arc;

use crate::diag::ParseError;
use crate::fmath as fm;
use crate::hash::{FNV_START, fnv1a};
use crate::types::{PI, clampf, minf};

/// The rate of the mixed stream, in frames (one left and one right sample) per second.
pub const OUT_RATE: u32 = 48_000;
/// How many sounds can play at once. Starting one more takes the oldest voice that is not looping.
pub const MAX_VOICES: usize = 32;

const MIN_RATE: u32 = 8_000;
const MAX_RATE: u32 = 192_000;
/// How many frames are mixed and handed to the sink at a time.
const CHUNK_FRAMES: usize = 1024;
/// The most audio one [`Audio::advance`] renders: a frame that took longer than this (a debugger stop) does not
/// make the sink catch up.
const MAX_ADVANCE_FRAMES: f64 = OUT_RATE as f64 / 4.0;
const MIN_PITCH: f32 = 0.1;
const MAX_PITCH: f32 = 8.0;

// ───────────────────────────── Sound ─────────────────────────────

/// Decoded audio: 16-bit PCM, mono or stereo (interleaved), at its own sample rate.
#[derive(Clone, Debug)]
pub struct Sound {
    rate: u32,
    channels: u8,
    data: Arc<[i16]>,
}

impl Sound {
    /// A sound from raw samples (`channels` interleaved).
    ///
    /// # Errors
    /// The rate is outside 8000 to 192000, `channels` is not 1 or 2, or `samples` is not a whole number of frames.
    pub fn from_pcm16(rate: u32, channels: u8, samples: Vec<i16>) -> Result<Sound, String> {
        if !(MIN_RATE..=MAX_RATE).contains(&rate) {
            return Err(format!("a sample rate of {rate} Hz is outside {MIN_RATE} to {MAX_RATE}"));
        }
        if !(1..=2).contains(&channels) {
            return Err(format!("{channels} channels: Prism plays mono (1) or stereo (2)"));
        }
        if !samples.len().is_multiple_of(usize::from(channels)) {
            return Err(format!("{} samples do not make whole frames of {channels} channels", samples.len()));
        }
        Ok(Sound { rate, channels, data: samples.into() })
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    /// Frames (one sample per channel) in the sound.
    pub fn frames(&self) -> usize {
        self.data.len() / usize::from(self.channels)
    }

    pub fn seconds(&self) -> f32 {
        self.frames() as f32 / self.rate as f32
    }

    /// The interleaved samples.
    pub fn samples(&self) -> &[i16] {
        &self.data
    }

    /// Reads a WAV file. `file` is only used in error messages.
    ///
    /// # Errors
    /// Not a WAV, a format other than PCM or float, more than two channels, or no sound data.
    pub fn decode_wav(file: &str, bytes: &[u8]) -> Result<Sound, ParseError> {
        let whole = |message: String, fix: &str| ParseError::whole(file, message, fix);
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(whole(
                "is not a WAV file (it has no RIFF/WAVE header)".into(),
                "save or export it as a PCM .wav; mp3 and ogg files are not read",
            ));
        }
        let (mut fmt, mut data, mut pos) = (None, None, 12_usize);
        while let (Some(id), Some(size)) = (bytes.get(pos..pos + 4), read_u32(bytes, pos + 4)) {
            let start = pos + 8;
            let size = size as usize;
            // A streamed WAV may claim more data than the file holds; take what is there.
            let body = &bytes[start.min(bytes.len())..start.saturating_add(size).min(bytes.len())];
            match id {
                b"fmt " => fmt = Some(parse_fmt(file, body)?),
                b"data" => {
                    data = Some(body);
                    break;
                }
                _ => {}
            }
            pos = start.saturating_add(size).saturating_add(size & 1); // chunks are padded to an even size
        }
        let fmt = fmt.ok_or_else(|| whole("has no 'fmt ' chunk".into(), "re-export it as a PCM .wav"))?;
        let data = data.ok_or_else(|| whole("has no sound data".into(), "re-export it as a PCM .wav"))?;
        let samples = convert(&fmt, data);
        if samples.is_empty() {
            return Err(whole("has no sound in it".into(), "it needs at least one frame of audio"));
        }
        Sound::from_pcm16(fmt.rate, fmt.channels, samples).map_err(|m| whole(m, "re-export it as a PCM .wav"))
    }

    /// The sound as a 16-bit PCM WAV file.
    pub fn to_wav(&self) -> Vec<u8> {
        encode_wav(self.rate, u16::from(self.channels), &self.data)
    }
}

struct Fmt {
    float: bool,
    channels: u8,
    rate: u32,
    bits: u16,
}

fn read_u16(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn parse_fmt(file: &str, body: &[u8]) -> Result<Fmt, ParseError> {
    let whole = |message: String, fix: &str| ParseError::whole(file, message, fix);
    let short = || whole("its 'fmt ' chunk is cut short".into(), "re-export it as a PCM .wav");
    let mut tag = read_u16(body, 0).ok_or_else(short)?;
    let channels = read_u16(body, 2).ok_or_else(short)?;
    let rate = read_u32(body, 4).ok_or_else(short)?;
    let bits = read_u16(body, 14).ok_or_else(short)?;
    if tag == 0xFFFE {
        tag = read_u16(body, 24).ok_or_else(short)?; // WAVE_FORMAT_EXTENSIBLE: the real tag is in the sub-format
    }
    let float = match tag {
        1 => false,
        3 => true,
        other => {
            return Err(whole(
                format!("uses audio format {other}, which is neither PCM nor float"),
                "export it as 'WAV, signed 16-bit PCM' (compressed WAVs such as ADPCM are not read)",
            ));
        }
    };
    let ok_bits = if float { bits == 32 } else { matches!(bits, 8 | 16 | 24 | 32) };
    if !ok_bits {
        return Err(whole(
            format!("has {bits}-bit {} samples", if float { "float" } else { "PCM" }),
            "export it as 16-bit PCM (8, 16, 24 and 32-bit PCM and 32-bit float are read)",
        ));
    }
    if !(1..=2).contains(&channels) {
        return Err(whole(
            format!("has {channels} channels"),
            "Prism plays mono or stereo: mix it down and export again",
        ));
    }
    if !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return Err(whole(
            format!("has a sample rate of {rate} Hz"),
            format!("use a rate between {MIN_RATE} and {MAX_RATE} Hz (44100 and 48000 are usual)").as_str(),
        ));
    }
    Ok(Fmt { float, channels: channels as u8, rate, bits })
}

/// A float sample in -1..1 to 16 bits, rounded, and saturated outside the range.
fn to_i16(x: f32) -> i16 {
    (clampf(x, -1.0, 1.0) * 32767.0).round() as i16
}

fn convert(fmt: &Fmt, data: &[u8]) -> Vec<i16> {
    let width = usize::from(fmt.bits / 8);
    let whole = data.len() / width / usize::from(fmt.channels) * usize::from(fmt.channels);
    data.chunks_exact(width)
        .take(whole)
        .map(|c| match (fmt.float, width) {
            (_, 1) => (i16::from(c[0]) - 128) << 8,
            (false, 2) => i16::from_le_bytes([c[0], c[1]]),
            (false, 3) => i16::from_le_bytes([c[1], c[2]]),
            (false, 4) => i16::from_le_bytes([c[2], c[3]]),
            _ => to_i16(f32::from_le_bytes([c[0], c[1], c[2], c[3]])),
        })
        .collect()
}

/// The 44-byte header of a 16-bit PCM WAV with `data_bytes` of samples after it.
fn wav_header(rate: u32, channels: u16, data_bytes: u32) -> [u8; 44] {
    let mut h = [0_u8; 44];
    let block = channels * 2;
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&data_bytes.saturating_add(36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16_u32.to_le_bytes());
    h[20..22].copy_from_slice(&1_u16.to_le_bytes());
    h[22..24].copy_from_slice(&channels.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * u32::from(block)).to_le_bytes());
    h[32..34].copy_from_slice(&block.to_le_bytes());
    h[34..36].copy_from_slice(&16_u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    h
}

/// A 16-bit PCM WAV file holding `samples` (interleaved).
pub fn encode_wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let bytes = u32::try_from(samples.len() * 2).unwrap_or(u32::MAX - 36);
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(&wav_header(rate, channels, bytes));
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out
}

// ───────────────────────────── Mixer ─────────────────────────────

/// Which volume control a sound is under (besides the master volume).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Bus {
    #[default]
    Sfx = 0,
    Music = 1,
}

/// How to play a sound. `PlayParams::default()` is full volume, centred, normal pitch, once, on the SFX bus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayParams {
    /// 0 is silent, 1 is the file's own level (up to 4).
    pub volume: f32,
    /// -1 is all left, 0 centre, +1 all right.
    pub pan: f32,
    /// 1 is the file's own speed and pitch, 2 an octave up and twice as fast (0.1 to 8).
    pub pitch: f32,
    pub looped: bool,
    pub bus: Bus,
}

impl Default for PlayParams {
    fn default() -> Self {
        PlayParams { volume: 1.0, pan: 0.0, pitch: 1.0, looped: false, bus: Bus::Sfx }
    }
}

impl PlayParams {
    pub fn volume(mut self, volume: f32) -> Self {
        self.volume = volume;
        self
    }
    pub fn pan(mut self, pan: f32) -> Self {
        self.pan = pan;
        self
    }
    pub fn pitch(mut self, pitch: f32) -> Self {
        self.pitch = pitch;
        self
    }
    /// Loops until stopped, on the music bus.
    pub fn music(mut self) -> Self {
        self.looped = true;
        self.bus = Bus::Music;
        self
    }
    pub fn looped(mut self) -> Self {
        self.looped = true;
        self
    }
}

/// A finite number in `lo..=hi`, or `default` for NaN and infinity.
fn sane(v: f32, lo: f32, hi: f32, default: f32) -> f32 {
    if v.is_finite() { clampf(v, lo, hi) } else { default }
}

/// A playing sound, to stop or adjust it. It goes stale (and every call with it does nothing) when the sound ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceId {
    slot: u8,
    serial: u32,
}

impl VoiceId {
    /// Not a voice: what starting an unknown or empty sound returns.
    pub const NONE: VoiceId = VoiceId { slot: 0, serial: 0 };
}

struct Voice {
    sound: Sound,
    serial: u32,
    /// Position in the sound, in its own frames.
    pos: f64,
    /// Source frames per output frame: sample-rate ratio times pitch.
    step: f64,
    volume: f32,
    pan: f32,
    pitch: f32,
    looped: bool,
    bus: Bus,
}

impl Voice {
    fn set_pitch(&mut self, pitch: f32) {
        self.pitch = sane(pitch, MIN_PITCH, MAX_PITCH, 1.0);
        self.step = f64::from(self.sound.rate) / f64::from(OUT_RATE) * f64::from(self.pitch);
    }
}

pub struct Mixer {
    voices: [Option<Voice>; MAX_VOICES],
    serial: u32,
    master: f32,
    bus: [f32; 2],
    started: u64,
    stolen: u64,
}

impl Default for Mixer {
    fn default() -> Self {
        Mixer { voices: std::array::from_fn(|_| None), serial: 0, master: 1.0, bus: [1.0; 2], started: 0, stolen: 0 }
    }
}

impl Mixer {
    /// Starts `sound`. When all [`MAX_VOICES`] are busy the oldest voice that is not looping is cut off (a looping one
    /// only if nothing else is left). A sound with no frames starts nothing and returns [`VoiceId::NONE`].
    pub fn play(&mut self, sound: &Sound, params: PlayParams) -> VoiceId {
        if sound.frames() == 0 {
            return VoiceId::NONE;
        }
        let slot = match self.voices.iter().position(Option::is_none) {
            Some(free) => free,
            None => {
                self.stolen += 1;
                self.voices
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| v.as_ref().map(|v| (v.looped, v.serial, i)))
                    .min()
                    .map_or(0, |(_, _, i)| i)
            }
        };
        self.serial = self.serial.wrapping_add(1).max(1);
        let mut voice = Voice {
            sound: sound.clone(),
            serial: self.serial,
            pos: 0.0,
            step: 1.0,
            volume: sane(params.volume, 0.0, 4.0, 1.0),
            pan: sane(params.pan, -1.0, 1.0, 0.0),
            pitch: 1.0,
            looped: params.looped,
            bus: params.bus,
        };
        voice.set_pitch(params.pitch);
        self.voices[slot] = Some(voice);
        self.started += 1;
        VoiceId { slot: slot as u8, serial: self.serial }
    }

    fn voice_mut(&mut self, id: VoiceId) -> Option<&mut Voice> {
        self.voices.get_mut(usize::from(id.slot))?.as_mut().filter(|v| v.serial == id.serial)
    }

    pub fn is_playing(&self, id: VoiceId) -> bool {
        self.voices.get(usize::from(id.slot)).and_then(Option::as_ref).is_some_and(|v| v.serial == id.serial)
    }

    /// Stops one voice; `false` when it had already ended.
    pub fn stop(&mut self, id: VoiceId) -> bool {
        if self.is_playing(id) {
            self.voices[usize::from(id.slot)] = None;
            true
        } else {
            false
        }
    }

    pub fn stop_all(&mut self) {
        self.voices.iter_mut().for_each(|v| *v = None);
    }

    /// Changes the volume of a voice that is playing (a fade is the game calling this each frame).
    pub fn set_volume(&mut self, id: VoiceId, volume: f32) {
        if let Some(v) = self.voice_mut(id) {
            v.volume = sane(volume, 0.0, 4.0, 1.0);
        }
    }

    pub fn set_pan(&mut self, id: VoiceId, pan: f32) {
        if let Some(v) = self.voice_mut(id) {
            v.pan = sane(pan, -1.0, 1.0, 0.0);
        }
    }

    pub fn set_pitch(&mut self, id: VoiceId, pitch: f32) {
        if let Some(v) = self.voice_mut(id) {
            v.set_pitch(pitch);
        }
    }

    /// The volume of everything, 0 to 1.
    pub fn set_master_volume(&mut self, volume: f32) {
        self.master = sane(volume, 0.0, 1.0, 1.0);
    }

    pub fn set_bus_volume(&mut self, bus: Bus, volume: f32) {
        self.bus[bus as usize] = sane(volume, 0.0, 1.0, 1.0);
    }

    pub fn master_volume(&self) -> f32 {
        self.master
    }

    pub fn bus_volume(&self, bus: Bus) -> f32 {
        self.bus[bus as usize]
    }

    /// Voices playing now.
    pub fn active(&self) -> usize {
        self.voices.iter().flatten().count()
    }

    /// Sounds started since the mixer was made, and how many of those cut an older voice off.
    pub fn started(&self) -> u64 {
        self.started
    }

    pub fn stolen(&self) -> u64 {
        self.stolen
    }

    /// Mixes the next `out.len() / 2` frames (interleaved left, right) into `out`, replacing what was there.
    pub fn render(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        let (master, bus) = (self.master, self.bus);
        for slot in &mut self.voices {
            let Some(v) = slot.as_mut() else { continue };
            let gain = v.volume * bus[v.bus as usize] * master;
            let (gl, gr) = pan_gains(v.sound.channels, v.pan);
            let (gl, gr) = (gl * gain, gr * gain);
            let data = &v.sound.data;
            let ch = usize::from(v.sound.channels);
            let len = data.len() / ch;
            let mut done = false;
            for frame in out.as_chunks_mut::<2>().0 {
                let i = v.pos as usize;
                let t = (v.pos - i as f64) as f32;
                let j = if i + 1 < len {
                    i + 1
                } else if v.looped {
                    0
                } else {
                    i
                };
                let (l0, r0) = frame_at(data, ch, i);
                let (l1, r1) = frame_at(data, ch, j);
                frame[0] += (l0 + (l1 - l0) * t) * gl;
                frame[1] += (r0 + (r1 - r0) * t) * gr;
                v.pos += v.step;
                if v.looped {
                    while v.pos >= len as f64 {
                        v.pos -= len as f64;
                    }
                } else if v.pos >= len as f64 {
                    done = true;
                    break;
                }
            }
            if done {
                *slot = None;
            }
        }
        for s in out.iter_mut() {
            *s = clampf(*s, -1.0, 1.0);
        }
    }
}

/// One frame of `data` as (left, right) in -1..1.
fn frame_at(data: &[i16], channels: usize, i: usize) -> (f32, f32) {
    if channels == 1 {
        let s = f32::from(data[i]) / 32768.0;
        (s, s)
    } else {
        (f32::from(data[2 * i]) / 32768.0, f32::from(data[2 * i + 1]) / 32768.0)
    }
}

/// Left and right gain for a pan position: constant power for a mono sound, balance for a stereo one.
fn pan_gains(channels: u8, pan: f32) -> (f32, f32) {
    if channels == 1 {
        let angle = (pan + 1.0) * (PI / 4.0);
        (fm::cos(angle), fm::sin(angle))
    } else {
        (minf(1.0, 1.0 - pan), minf(1.0, 1.0 + pan))
    }
}

// ───────────────────────────── Sinks ─────────────────────────────

/// Where mixed audio goes: interleaved stereo `f32` at [`OUT_RATE`], handed over in pieces of up to 1024 frames.
pub trait AudioSink {
    fn write(&mut self, frames: &[f32]);

    /// The run is over: flush and close. Called by [`Audio::finish`].
    ///
    /// # Errors
    /// Whatever went wrong writing, if the sink writes anywhere.
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Throws the audio away. The default sink.
pub struct NullSink;

impl AudioSink for NullSink {
    fn write(&mut self, _: &[f32]) {}
}

/// Writes the audio as a 16-bit stereo WAV file (`--audio-dump FILE`). The header is patched with the final size by
/// [`finish`](AudioSink::finish).
pub struct WavSink<W: Write + Seek> {
    out: W,
    frames: u64,
    bytes: Vec<u8>,
    error: Option<io::Error>,
}

impl<W: Write + Seek> WavSink<W> {
    /// # Errors
    /// Writing the header failed.
    pub fn new(mut out: W) -> io::Result<Self> {
        out.write_all(&wav_header(OUT_RATE, 2, 0))?;
        Ok(WavSink { out, frames: 0, bytes: Vec::with_capacity(CHUNK_FRAMES * 4), error: None })
    }
}

impl<W: Write + Seek> AudioSink for WavSink<W> {
    fn write(&mut self, frames: &[f32]) {
        if self.error.is_some() {
            return;
        }
        self.bytes.clear();
        self.bytes.extend(frames.iter().flat_map(|&s| to_i16(s).to_le_bytes()));
        if let Err(e) = self.out.write_all(&self.bytes) {
            self.error = Some(e);
        }
        self.frames += (frames.len() / 2) as u64;
    }

    fn finish(&mut self) -> io::Result<()> {
        if let Some(e) = self.error.take() {
            return Err(e);
        }
        let bytes = u32::try_from(self.frames * 4).unwrap_or(u32::MAX - 36);
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&wav_header(OUT_RATE, 2, bytes))?;
        self.out.seek(SeekFrom::End(0))?;
        self.out.flush()
    }
}

// ───────────────────────────── Audio ─────────────────────────────

/// A sound in the engine's bank.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SoundId(u32);

impl Default for SoundId {
    /// No sound: playing it does nothing. A game can hold a struct of ids before its files are loaded.
    fn default() -> Self {
        SoundId(u32::MAX)
    }
}

/// What the mixer has produced so far: for tests, `--report` and `--verify-determinism`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioStats {
    /// Frames sent to the sink.
    pub frames: u64,
    /// FNV-1a of every output sample as a little-endian 16-bit integer: equal runs have equal hashes, on any machine.
    pub hash: u64,
    /// The largest absolute sample so far, 0 to 1.
    pub peak: f32,
    /// Sounds started, and sounds that cut an older one off because all voices were busy.
    pub started: u64,
    pub stolen: u64,
}

/// The engine's sound: a bank of named sounds, a [`Mixer`] and a [`AudioSink`].
pub struct Audio {
    mixer: Mixer,
    bank: Vec<(String, Sound)>,
    sink: Box<dyn AudioSink>,
    /// Frames owed to the sink: the fraction of a frame left over from the last [`advance`](Audio::advance).
    due: f64,
    scratch: Vec<f32>,
    frames: u64,
    hash: u64,
    peak: f32,
}

impl Default for Audio {
    fn default() -> Self {
        Audio::new()
    }
}

impl Audio {
    pub fn new() -> Audio {
        Audio {
            mixer: Mixer::default(),
            bank: Vec::new(),
            sink: Box::new(NullSink),
            due: 0.0,
            scratch: vec![0.0; CHUNK_FRAMES * 2],
            frames: 0,
            hash: FNV_START,
            peak: 0.0,
        }
    }

    /// Where the audio goes from now on (the previous sink is dropped without `finish`).
    pub fn set_sink(&mut self, sink: Box<dyn AudioSink>) {
        self.sink = sink;
    }

    /// Ends the run for the sink (a WAV file gets its final size).
    ///
    /// # Errors
    /// The sink's own error, such as a full disk.
    pub fn finish(&mut self) -> io::Result<()> {
        self.sink.finish()
    }

    // ---- the bank ----

    /// Puts `sound` in the bank under `name`. A name that is already there keeps its [`SoundId`] and gets the new
    /// sound (a hot reload): voices already playing it finish the old one, the next play uses the new one.
    pub fn add(&mut self, name: &str, sound: Sound) -> SoundId {
        if let Some(i) = self.bank.iter().position(|(n, _)| n == name) {
            self.bank[i].1 = sound;
            return SoundId(i as u32);
        }
        self.bank.push((name.to_owned(), sound));
        SoundId((self.bank.len() - 1) as u32)
    }

    /// Decodes a WAV file and adds it under `name`.
    ///
    /// # Errors
    /// See [`Sound::decode_wav`].
    pub fn add_wav(&mut self, name: &str, file: &str, bytes: &[u8]) -> Result<SoundId, ParseError> {
        Ok(self.add(name, Sound::decode_wav(file, bytes)?))
    }

    pub fn id(&self, name: &str) -> Option<SoundId> {
        self.bank.iter().position(|(n, _)| n == name).map(|i| SoundId(i as u32))
    }

    pub fn sound(&self, id: SoundId) -> Option<&Sound> {
        self.bank.get(id.0 as usize).map(|(_, s)| s)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.bank.iter().map(|(n, _)| n.as_str())
    }

    // ---- playing ----

    /// Starts a sound from the bank. An unknown id plays nothing and returns [`VoiceId::NONE`].
    pub fn play(&mut self, id: SoundId, params: PlayParams) -> VoiceId {
        match self.bank.get(id.0 as usize) {
            Some((_, sound)) => self.mixer.play(sound, params),
            None => VoiceId::NONE,
        }
    }

    /// [`play`](Audio::play) by name, for code that did not keep the id. The id is the faster way.
    pub fn play_named(&mut self, name: &str, params: PlayParams) -> VoiceId {
        self.id(name).map_or(VoiceId::NONE, |id| self.play(id, params))
    }

    pub fn mixer(&mut self) -> &mut Mixer {
        &mut self.mixer
    }

    pub fn stop(&mut self, id: VoiceId) -> bool {
        self.mixer.stop(id)
    }

    pub fn stop_all(&mut self) {
        self.mixer.stop_all();
    }

    pub fn is_playing(&self, id: VoiceId) -> bool {
        self.mixer.is_playing(id)
    }

    pub fn set_master_volume(&mut self, volume: f32) {
        self.mixer.set_master_volume(volume);
    }

    pub fn set_bus_volume(&mut self, bus: Bus, volume: f32) {
        self.mixer.set_bus_volume(bus, volume);
    }

    // ---- time ----

    /// Mixes `dt` seconds of audio into the sink. The engine calls this once per frame with the frame's real time, so
    /// a headless run (one fixed step per frame) mixes exactly `OUT_RATE / fixed_hz` frames each time.
    pub fn advance(&mut self, dt: f64) {
        if dt.is_nan() || dt <= 0.0 {
            return;
        }
        self.due += dt * f64::from(OUT_RATE);
        // The small bias keeps 1/60 s from rounding to 799.99999 frames; what is not rendered stays owed.
        let n = (self.due + 1e-6).floor().min(MAX_ADVANCE_FRAMES);
        self.due = if n >= MAX_ADVANCE_FRAMES { 0.0 } else { self.due - n };
        let mut left = n as usize;
        while left > 0 {
            let k = left.min(CHUNK_FRAMES);
            let buf = &mut self.scratch[..k * 2];
            self.mixer.render(buf);
            for &s in buf.iter() {
                let q = to_i16(s);
                self.hash = fnv1a(self.hash, &q.to_le_bytes());
                self.peak = self.peak.max(s.abs());
            }
            self.sink.write(buf);
            self.frames += k as u64;
            left -= k;
        }
    }

    pub fn stats(&self) -> AudioStats {
        AudioStats {
            frames: self.frames,
            hash: self.hash,
            peak: self.peak,
            started: self.mixer.started,
            stolen: self.mixer.stolen,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono(samples: &[i16]) -> Sound {
        Sound::from_pcm16(OUT_RATE, 1, samples.to_vec()).unwrap()
    }

    fn stereo(samples: &[i16]) -> Sound {
        Sound::from_pcm16(OUT_RATE, 2, samples.to_vec()).unwrap()
    }

    fn render(m: &mut Mixer, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * 2];
        m.render(&mut out);
        out
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    /// A WAV file around raw `data`, with the given format fields.
    fn wav(tag: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend(tag.to_le_bytes());
        fmt.extend(channels.to_le_bytes());
        fmt.extend(rate.to_le_bytes());
        fmt.extend((rate * u32::from(channels) * u32::from(bits / 8)).to_le_bytes());
        fmt.extend((channels * (bits / 8)).to_le_bytes());
        fmt.extend(bits.to_le_bytes());
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        out.extend(b"fmt ");
        out.extend((fmt.len() as u32).to_le_bytes());
        out.extend(&fmt);
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn a_wav_round_trips() {
        let s = Sound::from_pcm16(22_050, 2, vec![0, 1000, -1000, 32767, -32768, 5]).unwrap();
        let back = Sound::decode_wav("a.wav", &s.to_wav()).unwrap();
        assert_eq!((back.rate(), back.channels(), back.frames()), (22_050, 2, 3));
        assert_eq!(back.samples(), s.samples());
    }

    #[test]
    fn every_supported_sample_format_becomes_16_bit() {
        let d = |bytes: &[u8]| Sound::decode_wav("f.wav", bytes).unwrap().samples().to_vec();
        assert_eq!(d(&wav(1, 1, 8000, 8, &[0, 128, 255])), [-32768, 0, 32512], "8-bit is unsigned");
        assert_eq!(d(&wav(1, 1, 8000, 16, &[0x34, 0x12, 0x00, 0x80])), [0x1234, -32768]);
        assert_eq!(d(&wav(1, 1, 8000, 24, &[0xFF, 0xFF, 0x7F, 0x00, 0x00, 0x80])), [32767, -32768]);
        assert_eq!(d(&wav(1, 1, 8000, 32, &[0, 0, 0, 0x40])), [16384]);
        let floats: Vec<u8> = [0.5_f32, -1.0, 2.0].iter().flat_map(|f| f.to_le_bytes()).collect();
        assert_eq!(d(&wav(3, 1, 8000, 32, &floats)), [16384, -32767, 32767], "float is rounded and saturated");
        // the extensible header carries the real tag further in
        let mut ext = wav(0xFFFE, 1, 8000, 16, &[1, 0]);
        ext[16..20].copy_from_slice(&40_u32.to_le_bytes()); // chunk size grows by 24 bytes
        let tail: Vec<u8> = [&[22_u8, 0, 16, 0, 0, 0, 0, 0][..], &[1, 0], &[0; 14]].concat();
        ext.splice(36..36, tail);
        assert_eq!(d(&ext), [1]);
    }

    #[test]
    fn odd_chunks_and_streamed_sizes_are_read() {
        // an odd-sized chunk before the data is followed by one pad byte
        let mut w = wav(1, 1, 8000, 16, &[]);
        w.truncate(36);
        w.extend(b"LIST\x03\0\0\0abc\0data\x04\0\0\0\x01\0\x02\0");
        assert_eq!(Sound::decode_wav("o.wav", &w).unwrap().samples(), [1, 2]);
        // the data chunk claims more than the file holds (a recording cut short): the rest is taken
        let mut w = wav(1, 1, 8000, 16, &[1, 0, 2, 0, 3, 0]);
        let at = w.len() - 6 - 4;
        w[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Sound::decode_wav("s.wav", &w).unwrap().samples(), [1, 2, 3]);
        // a half frame at the end is dropped, not read as a click
        assert_eq!(Sound::decode_wav("h.wav", &wav(1, 2, 8000, 16, &[1, 0, 2, 0, 3, 0])).unwrap().frames(), 1);
    }

    #[test]
    fn a_bad_wav_says_what_is_wrong_and_how_to_fix_it() {
        let e = |bytes: &[u8]| Sound::decode_wav("boom.wav", bytes).unwrap_err();
        let not_wav = e(b"OggS....");
        assert!(not_wav.message.contains("not a WAV") && not_wav.fix.contains("mp3"), "{not_wav}");
        assert!(e(&wav(1, 6, 48_000, 16, &[0; 12])).message.contains("6 channels"));
        assert!(e(&wav(2, 1, 8000, 4, &[0; 4])).message.contains("audio format 2"));
        assert!(e(&wav(1, 1, 8000, 12, &[0; 4])).message.contains("12-bit"));
        assert!(e(&wav(1, 1, 1000, 16, &[0; 4])).message.contains("1000 Hz"));
        assert!(e(&wav(1, 1, 8000, 16, &[])).message.contains("no sound"));
        let mut no_data = wav(1, 1, 8000, 16, &[]);
        no_data.truncate(36);
        assert!(e(&no_data).message.contains("no sound data"));
        assert!(e(&no_data[..20]).message.contains("fmt"), "a cut-off header");
        assert!(not_wav.to_string().starts_with("boom.wav: "), "{not_wav}");
    }

    #[test]
    fn sounds_are_validated() {
        assert!(Sound::from_pcm16(100, 1, vec![0]).is_err());
        assert!(Sound::from_pcm16(48_000, 3, vec![0; 3]).is_err());
        assert!(Sound::from_pcm16(48_000, 2, vec![0; 3]).is_err());
        let s = mono(&[0; 24_000]);
        assert!((s.seconds() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn a_mono_sound_is_centred_with_constant_power_and_pans_to_one_side() {
        let s = mono(&[16384; 8]);
        let mut m = Mixer::default();
        m.play(&s, PlayParams::default());
        let out = render(&mut m, 2);
        assert!(close(out[0], 0.5 * std::f32::consts::FRAC_1_SQRT_2) && close(out[1], out[0]), "{out:?}");

        let mut m = Mixer::default();
        m.play(&s, PlayParams::default().pan(-1.0));
        let out = render(&mut m, 1);
        assert!(close(out[0], 0.5) && close(out[1], 0.0), "{out:?}");
        let mut m = Mixer::default();
        m.play(&s, PlayParams::default().pan(1.0).volume(0.5));
        let out = render(&mut m, 1);
        assert!(close(out[0], 0.0) && close(out[1], 0.25), "{out:?}");
    }

    #[test]
    fn a_stereo_sound_keeps_its_sides_and_pan_is_a_balance() {
        let s = stereo(&[16384, -16384, 16384, -16384]);
        let mut m = Mixer::default();
        m.play(&s, PlayParams::default());
        let out = render(&mut m, 1);
        assert!(close(out[0], 0.5) && close(out[1], -0.5), "{out:?}");
        let mut m = Mixer::default();
        m.play(&s, PlayParams::default().pan(1.0));
        let out = render(&mut m, 1);
        assert!(close(out[0], 0.0) && close(out[1], -0.5), "the left side is turned down: {out:?}");
    }

    #[test]
    fn a_sound_ends_and_its_voice_goes_stale() {
        let s = mono(&[1000; 4]);
        let mut m = Mixer::default();
        let id = m.play(&s, PlayParams::default());
        assert!(m.is_playing(id) && m.active() == 1);
        let out = render(&mut m, 8);
        assert!(out[..8].iter().all(|&x| x != 0.0) && out[8..].iter().all(|&x| x == 0.0), "{out:?}");
        assert!(!m.is_playing(id) && m.active() == 0);
        assert!(!m.stop(id), "stopping a finished voice does nothing");
        // the slot is reused, and the old id must not reach the new voice
        let id2 = m.play(&s, PlayParams::default());
        assert!(!m.is_playing(id) && m.is_playing(id2));
        m.set_volume(id, 0.0);
        let out = render(&mut m, 1);
        assert!(out[0] != 0.0, "the stale id changed nothing");
        assert_eq!(m.play(&mono(&[]), PlayParams::default()), VoiceId::NONE);
        assert!(!m.is_playing(VoiceId::NONE));
    }

    #[test]
    fn a_loop_repeats_until_stopped() {
        let s = mono(&[100, 200, 300]);
        let mut m = Mixer::default();
        let id = m.play(&s, PlayParams::default().looped().pan(-1.0));
        let out = render(&mut m, 7);
        let left: Vec<f32> = out.chunks(2).map(|f| f[0]).collect();
        assert_eq!(left[..3], left[3..6], "the pattern repeats");
        assert_eq!(left[0], left[6]);
        assert!(m.is_playing(id));
        assert!(m.stop(id) && m.active() == 0);
    }

    #[test]
    fn pitch_changes_the_speed_and_the_sample_rate_is_converted() {
        // twice as fast: 8 frames last 4
        let mut m = Mixer::default();
        m.play(&mono(&[1000; 8]), PlayParams::default().pitch(2.0));
        let out = render(&mut m, 8);
        assert!(out[6] != 0.0 && out[8] == 0.0, "{out:?}");
        // a 24 kHz sound lasts twice as many output frames, with the in-between frames interpolated
        let low = Sound::from_pcm16(24_000, 2, vec![0, 0, 16384, 16384, 0, 0]).unwrap();
        let mut m = Mixer::default();
        m.play(&low, PlayParams::default());
        let out = render(&mut m, 8);
        let left: Vec<f32> = out.chunks(2).map(|f| f[0]).collect();
        assert!(close(left[0], 0.0) && close(left[1], 0.25) && close(left[2], 0.5) && close(left[3], 0.25), "{left:?}");
        assert!(close(left[4], 0.0) && close(left[5], 0.0), "and it is over after 6 frames: {left:?}");
        // a voice changed while it plays
        let mut m = Mixer::default();
        let id = m.play(&mono(&[1000; 16]), PlayParams::default());
        m.set_pitch(id, 4.0);
        let out = render(&mut m, 8);
        assert!(out[6] != 0.0 && out[8] == 0.0, "4x speed: 16 frames last 4: {out:?}");
    }

    #[test]
    fn volume_buses_and_master_multiply_and_the_sum_is_clipped() {
        let s = mono(&[32767; 4]);
        let mut m = Mixer::default();
        m.play(&s, PlayParams::default().pan(-1.0).volume(0.5));
        m.set_master_volume(0.5);
        m.set_bus_volume(Bus::Sfx, 0.5);
        assert!(close(render(&mut m, 1)[0], 0.125));
        m.set_master_volume(1.0);
        m.set_bus_volume(Bus::Sfx, 1.0);
        m.play(&s, PlayParams::default().pan(-1.0).music());
        m.set_bus_volume(Bus::Music, 0.0);
        assert!(close(render(&mut m, 1)[0], 0.5), "the music bus is off, the other voice stays");
        let mut m = Mixer::default();
        for _ in 0..3 {
            m.play(&s, PlayParams::default().pan(-1.0));
        }
        assert_eq!(render(&mut m, 1)[0], 1.0, "three full-scale voices clip to 1");
    }

    #[test]
    fn nonsense_parameters_are_made_sane() {
        let mut m = Mixer::default();
        let p = PlayParams { volume: f32::NAN, pan: f32::INFINITY, pitch: f32::NAN, ..PlayParams::default() };
        m.play(&mono(&[16384; 4]), p);
        let out = render(&mut m, 1);
        assert!(out[0].is_finite() && out[1].is_finite() && out[0] > 0.0, "{out:?}");
        m.set_master_volume(f32::NAN);
        assert_eq!(m.master_volume(), 1.0);
        let mut m = Mixer::default();
        m.play(&mono(&[1000; 100]), PlayParams::default().pitch(1e9));
        assert!(render(&mut m, 100).iter().all(|x| x.is_finite()));
    }

    #[test]
    fn when_every_voice_is_busy_the_oldest_non_looping_one_is_cut() {
        let s = mono(&[1000; 100_000]);
        let mut m = Mixer::default();
        let music = m.play(&s, PlayParams::default().music());
        let ids: Vec<VoiceId> = (0..MAX_VOICES - 1).map(|_| m.play(&s, PlayParams::default())).collect();
        assert_eq!((m.active(), m.stolen()), (MAX_VOICES, 0));
        let newest = m.play(&s, PlayParams::default());
        assert_eq!((m.active(), m.stolen()), (MAX_VOICES, 1));
        assert!(!m.is_playing(ids[0]), "the oldest sound effect went");
        assert!(m.is_playing(ids[1]) && m.is_playing(music) && m.is_playing(newest), "the music stayed");
    }

    #[test]
    fn a_frame_at_sixty_hertz_is_exactly_800_samples() {
        let mut a = Audio::new();
        for _ in 0..60 {
            a.advance(1.0 / 60.0);
        }
        assert_eq!(a.stats().frames, 48_000);
        // an uneven rate owes the fraction to the next frame: nothing is lost over a second
        let mut a = Audio::new();
        for _ in 0..144 {
            a.advance(1.0 / 144.0);
        }
        assert!((47_999..=48_000).contains(&a.stats().frames), "{}", a.stats().frames);
        // a long stall does not make the sink catch up
        let mut a = Audio::new();
        a.advance(30.0);
        assert_eq!(a.stats().frames, OUT_RATE as u64 / 4);
        a.advance(f64::NAN);
        a.advance(-1.0);
        assert_eq!(a.stats().frames, OUT_RATE as u64 / 4);
    }

    #[test]
    fn the_bank_replaces_by_name_and_keeps_the_id() {
        let mut a = Audio::new();
        let id = a.add("beep", mono(&[1000; 10]));
        assert_eq!(a.id("beep"), Some(id));
        assert_eq!(a.id("boop"), None);
        assert_eq!(a.add("beep", mono(&[2000; 20])), id, "a reload keeps the id");
        assert_eq!(a.sound(id).unwrap().frames(), 20);
        assert_eq!(a.names().collect::<Vec<_>>(), ["beep"]);
        assert_eq!(a.play_named("nope", PlayParams::default()), VoiceId::NONE);
        assert_eq!(a.play(SoundId(99), PlayParams::default()), VoiceId::NONE);
        assert_eq!(a.play(SoundId::default(), PlayParams::default()), VoiceId::NONE, "the default id is no sound");
        let v = a.play_named("beep", PlayParams::default());
        assert!(a.is_playing(v) && a.stop(v) && !a.is_playing(v));
    }

    #[test]
    fn the_same_play_gives_the_same_hash_and_a_different_one_a_different_hash() {
        let run = |loud: i16| {
            let mut a = Audio::new();
            let id = a.add("tick", mono(&[loud; 3000]));
            for f in 0..120 {
                if f % 30 == 0 {
                    a.play(id, PlayParams::default().pan(0.3));
                }
                a.advance(1.0 / 60.0);
            }
            a.stats()
        };
        let (x, y, z) = (run(9000), run(9000), run(9001));
        assert_eq!(x, y);
        assert_ne!(x.hash, z.hash);
        assert_eq!((x.frames, x.started), (96_000, 4));
        assert!(x.peak > 0.2 && x.peak < 0.3, "{}", x.peak);
        // silence of the same length has one fixed hash, not zero
        let mut quiet = Audio::new();
        (0..120).for_each(|_| quiet.advance(1.0 / 60.0));
        assert_ne!(quiet.stats().hash, FNV_START);
        assert_eq!(quiet.stats().peak, 0.0);
    }

    #[test]
    fn a_wav_sink_writes_a_playable_file_with_the_right_sizes() {
        let mut m = Mixer::default();
        m.play(&mono(&[12_000; 1600]), PlayParams::default().pan(-1.0));
        let mut sink = WavSink::new(io::Cursor::new(Vec::new())).unwrap();
        let mut out = vec![0.0; 800 * 2];
        for _ in 0..3 {
            m.render(&mut out);
            sink.write(&out);
        }
        sink.finish().unwrap();
        let bytes = sink.out.into_inner();
        assert_eq!(bytes.len(), 44 + 2400 * 4);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 2400 * 4, "RIFF size is patched");
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 2400 * 4, "data size is patched");
        let back = Sound::decode_wav("out.wav", &bytes).unwrap();
        assert_eq!((back.rate(), back.channels(), back.frames()), (OUT_RATE, 2, 2400));
        let (left, right): (Vec<i16>, Vec<i16>) = back.samples().chunks(2).map(|f| (f[0], f[1])).unzip();
        assert!(
            left[..1600].iter().all(|&x| x == 12_000) && left[1600..].iter().all(|&x| x == 0),
            "1600 frames, then silence"
        );
        assert!(right.iter().all(|&x| x == 0), "panned hard left");

        // rounding and saturation at full scale
        let mut sink = WavSink::new(io::Cursor::new(Vec::new())).unwrap();
        sink.write(&[0.5, -0.5, 1.5, -1.5]);
        sink.finish().unwrap();
        let back = Sound::decode_wav("clip.wav", &sink.out.into_inner()).unwrap();
        assert_eq!(back.samples(), [16384, -16384, 32767, -32767]);
    }

    #[test]
    fn a_failing_sink_reports_at_the_end_not_every_frame() {
        /// Takes the 44-byte header, then fails every write.
        struct Full(usize);
        impl Write for Full {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    self.0 = b.len();
                    Ok(b.len())
                } else {
                    Err(io::Error::other("disk full"))
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl Seek for Full {
            fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
                Ok(0)
            }
        }
        let mut sink = WavSink::new(Full(0)).unwrap();
        sink.write(&[0.1; 8]);
        sink.write(&[0.1; 8]); // after the first failure the sink stops trying
        let e = sink.finish().unwrap_err();
        assert!(e.to_string().contains("disk full"), "{e}");
        assert!(sink.finish().is_err(), "the header patch fails on the full disk too");
    }
}
