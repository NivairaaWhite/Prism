//! The sound card: an [`AudioSink`] that plays through the default output device (via `cpal`).
//!
//! The game thread mixes exactly as it always has and pushes interleaved stereo `f32` at [`OUT_RATE`] into a
//! lock-free single-producer, single-consumer ring. The device's own thread (cpal's callback) pulls from it,
//! resamples to the device's rate (linear interpolation, skipped when the rates match), puts the stereo pair on the
//! device's first two channels and converts to whatever sample format the device wants. Neither side ever waits for
//! the other: an empty ring plays silence until [`PREBUFFER_MS`] of audio has built up again, and a full one makes the
//! game thread drop what does not fit. The engine mixes by the wall clock, so after a stall the game hands over all it
//! owes at once while the device was silent; starting again, the pump keeps only the newest cushion (plus one game
//! frame) instead of playing the old audio late for the rest of the run.
//!
//! Only presentation lives here. The mixer, the audio hash in `--report` and `--audio-dump` do not know this module
//! exists, and headless runs never open it, so determinism is untouched. If the device cannot be opened the game
//! runs silent (see [`DeviceSink::open`]); if it disappears mid-game (headphones unplugged) the sink retries with a
//! growing delay.
//!
//! The ring is made of `AtomicU32`s holding `f32` bits, so it needs no `unsafe`.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::audio::{AudioSink, OUT_RATE};

/// How much audio is queued before the device starts to play it (and again after it ran dry). More rides out slower
/// frames, less answers a sound sooner.
pub const PREBUFFER_MS: u32 = 40;
/// Room for this many frames in the ring (a power of two).
const RING_FRAMES: usize = 16_384;
const PREBUFFER_FRAMES: usize = (OUT_RATE as usize * PREBUFFER_MS as usize) / 1000;
/// The longest wait between attempts to reopen a device that went away.
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// When the pump (re)starts it keeps at most the cushion plus this many frames: anything older was mixed while the
/// device was silent, so it is skipped instead of played late. This is about one game frame (800 at 60 Hz), which a
/// cold start holds on top of the cushion anyway.
const STALE_SLACK_FRAMES: usize = 1024;
/// A dry spell this early in the stream is the game opening its window (the first frames of a window are slow on
/// Windows), and one this close to the end is the window being closed (a click held on the close button stops the
/// game's loop). Neither is a sound problem, so neither is reported at exit.
const WARMUP_MS: u64 = 2000;
const COOLDOWN_MS: u64 = 500;
/// How many dry spells are remembered with their time; a run with more than this is not about opening or closing.
const LOGGED_SPELLS: usize = 8;
/// Frames thrown away while the device was not playing before the exit line mentions them: half a second of sound.
const IDLE_DROPS_WORTH_REPORTING: u64 = OUT_RATE as u64 / 2;

// ───────────────────────────── the ring ─────────────────────────────

struct Shared {
    /// `f32` bits. Two slots (left, right) per frame.
    buf: Box<[AtomicU32]>,
    mask: usize,
    /// Slots read so far. Written by the consumer only.
    head: AtomicUsize,
    /// Slots written so far. Written by the producer only.
    tail: AtomicUsize,
    /// The most frames the producer lets queue up (set by the consumer from what the device needs).
    limit: AtomicUsize,
    /// Whether the device is playing what is queued (`true`) or waiting for the cushion to build (`false`). Written
    /// by the consumer; the producer reads it to tell dropped sound from audio that nobody was listening to.
    playing: AtomicBool,
}

/// The game thread's end. Not `Clone`: there is exactly one.
struct Producer {
    shared: Arc<Shared>,
}

/// The device thread's end. Not `Clone`: there is exactly one.
struct Consumer {
    shared: Arc<Shared>,
}

fn ring(frames: usize) -> (Producer, Consumer) {
    assert!(frames.is_power_of_two(), "the ring size must be a power of two");
    let slots = frames * 2;
    let shared = Arc::new(Shared {
        buf: (0..slots).map(|_| AtomicU32::new(0)).collect(),
        mask: slots - 1,
        head: AtomicUsize::new(0),
        tail: AtomicUsize::new(0),
        limit: AtomicUsize::new(limit_for(PREBUFFER_FRAMES)),
        playing: AtomicBool::new(false),
    });
    (Producer { shared: shared.clone() }, Consumer { shared })
}

/// How far ahead of the device the game thread may run when the device wants `need` frames queued: far enough for a
/// frame's worth of audio on top, near enough that the sound is not late.
fn limit_for(need: usize) -> usize {
    need * 2 + 2048
}

impl Producer {
    /// Queues as many whole frames of `samples` as fit (room in the ring, and the latency limit) and returns how many
    /// *frames* it took. The rest is dropped: the newest audio, so what is already queued still plays in order.
    fn push(&mut self, samples: &[f32]) -> usize {
        let s = &*self.shared;
        let head = s.head.load(Ordering::Acquire);
        let tail = s.tail.load(Ordering::Relaxed);
        let used = tail.wrapping_sub(head);
        let room = (s.buf.len() - used).min((s.limit.load(Ordering::Relaxed) * 2).saturating_sub(used));
        let n = samples.len().min(room) & !1; // whole frames only
        for (i, &x) in samples[..n].iter().enumerate() {
            s.buf[tail.wrapping_add(i) & s.mask].store(x.to_bits(), Ordering::Relaxed);
        }
        s.tail.store(tail.wrapping_add(n), Ordering::Release);
        n / 2
    }

    /// [`push`](Self::push) and the bookkeeping for what did not fit. Frames lost while the device is playing are
    /// sound that was dropped; frames lost while it is not (it has not started yet, or is refilling after a dry spell)
    /// were never going to be heard: the pump starts from the newest cushion anyway.
    fn send(&mut self, samples: &[f32], counters: &Counters) {
        let taken = self.push(samples);
        let lost = (samples.len() / 2 - taken) as u64;
        if lost > 0 {
            let which =
                if self.shared.playing.load(Ordering::Relaxed) { &counters.dropped } else { &counters.idle_dropped };
            which.fetch_add(lost, Ordering::Relaxed);
        }
    }
}

impl Consumer {
    /// Frames waiting.
    fn queued(&self) -> usize {
        let s = &*self.shared;
        s.tail.load(Ordering::Acquire).wrapping_sub(s.head.load(Ordering::Relaxed)) / 2
    }

    fn pop(&mut self) -> Option<[f32; 2]> {
        let s = &*self.shared;
        let head = s.head.load(Ordering::Relaxed);
        if s.tail.load(Ordering::Acquire).wrapping_sub(head) < 2 {
            return None;
        }
        let l = f32::from_bits(s.buf[head & s.mask].load(Ordering::Relaxed));
        let r = f32::from_bits(s.buf[head.wrapping_add(1) & s.mask].load(Ordering::Relaxed));
        s.head.store(head.wrapping_add(2), Ordering::Release);
        Some([l, r])
    }

    /// Throws the oldest frames away until `keep` are left; returns how many went. Only the consumer moves `head`, so
    /// this cannot collide with the producer, which only ever sees more room.
    fn discard_to(&mut self, keep: usize) -> usize {
        let s = &*self.shared;
        let head = s.head.load(Ordering::Relaxed);
        let queued = s.tail.load(Ordering::Acquire).wrapping_sub(head) / 2;
        let skip = queued.saturating_sub(keep);
        if skip > 0 {
            s.head.store(head.wrapping_add(skip * 2), Ordering::Release);
        }
        skip
    }

    fn set_limit(&self, frames: usize) {
        self.shared.limit.store(frames, Ordering::Relaxed);
    }

    fn set_playing(&self, playing: bool) {
        self.shared.playing.store(playing, Ordering::Relaxed);
    }
}

// ───────────────────────────── the device thread's side ─────────────────────────────

/// What went wrong, counted for the end-of-run line.
#[derive(Default)]
struct Counters {
    /// Times the device found the ring empty while playing.
    underruns: AtomicU64,
    /// Frames the game thread had to drop because the ring was at its limit while the device was playing.
    dropped: AtomicU64,
    /// Frames that did not fit while the device was not playing (not started yet, or refilling): see [`Producer::send`].
    idle_dropped: AtomicU64,
    /// The stream's own clock in milliseconds: how much the device has asked for so far, at the end of its latest
    /// callback. It keeps counting across a reopened device.
    stream_ms: AtomicU64,
    /// The stream time of the first dry spells, in milliseconds plus one (0 = not used).
    dry_at: [AtomicU32; LOGGED_SPELLS],
}

impl Counters {
    fn note_underrun(&self, at_ms: u64) {
        let n = self.underruns.fetch_add(1, Ordering::Relaxed);
        if let Some(slot) = usize::try_from(n).ok().and_then(|n| self.dry_at.get(n)) {
            slot.store(u32::try_from(at_ms.saturating_add(1)).unwrap_or(u32::MAX), Ordering::Relaxed);
        }
    }

    /// What the end-of-run line should say, or `None` for a run with nothing to report. Dry spells in the first
    /// [`WARMUP_MS`] and the last [`COOLDOWN_MS`] of the stream are left out (see there); every other one is named
    /// with its time, so that "it ran dry" can be matched with what was happening in the game.
    fn report(&self) -> Option<String> {
        let total = self.underruns.load(Ordering::Relaxed);
        let ended = self.stream_ms.load(Ordering::Relaxed);
        let logged = usize::try_from(total).map_or(LOGGED_SPELLS, |t| t.min(LOGGED_SPELLS));
        let times: Vec<u64> = self.dry_at[..logged]
            .iter()
            .map(|s| u64::from(s.load(Ordering::Relaxed)).saturating_sub(1))
            .filter(|&at| at >= WARMUP_MS && at + COOLDOWN_MS <= ended)
            .collect();
        let unlogged = total.saturating_sub(LOGGED_SPELLS as u64);
        let spells = times.len() as u64 + unlogged;
        let dropped = self.dropped.load(Ordering::Relaxed);

        let mut parts = Vec::new();
        if spells > 0 {
            let at: Vec<String> = times.iter().map(|&t| format!("{:.1} s", t as f64 / 1000.0)).collect();
            let when = match (at.is_empty(), unlogged > 0) {
                (true, _) => String::new(),
                (false, false) => format!(" (at {})", at.join(", ")),
                (false, true) => format!(" (at {}, and more)", at.join(", ")),
            };
            parts.push(format!("the device ran dry {spells} time(s){when}"));
        }
        if dropped > 0 {
            parts.push(format!("{dropped} frame(s) of audio were dropped"));
        }
        // Sound that did not fit while the device was not playing is normal for a moment (the device takes a while to
        // start); this much of it means the device did not start, or did not come back.
        let idle = self.idle_dropped.load(Ordering::Relaxed);
        if idle >= IDLE_DROPS_WORTH_REPORTING {
            parts.push(format!(
                "{:.1} s of sound was thrown away while the device was not playing",
                idle as f64 / f64::from(OUT_RATE)
            ));
        }
        (!parts.is_empty()).then(|| parts.join(" and "))
    }
}

/// Everything the device callback does, apart from talking to cpal, so it can be tested without a sound card.
struct Pump {
    rx: Consumer,
    /// Mixer frames consumed per device frame: `OUT_RATE / device rate`.
    step: f64,
    /// Where the next device frame falls between `from` and `to`, 0 to 1.
    pos: f64,
    from: [f32; 2],
    to: [f32; 2],
    /// Playing (`true`) or waiting for the ring to fill (`false`).
    playing: bool,
    counters: Arc<Counters>,
    device_rate: u64,
    /// The stream clock when this pump was made (a reopened device carries on from where the last one stopped), the
    /// device frames asked for since, and the time at the start of the current callback.
    base_ms: u64,
    asked: u64,
    now_ms: u64,
}

impl Pump {
    fn new(rx: Consumer, device_rate: u32, counters: Arc<Counters>) -> Pump {
        let base_ms = counters.stream_ms.load(Ordering::Relaxed);
        Pump {
            rx,
            step: f64::from(OUT_RATE) / f64::from(device_rate.max(1)),
            pos: 0.0,
            from: [0.0; 2],
            to: [0.0; 2],
            playing: false,
            counters,
            device_rate: u64::from(device_rate.max(1)),
            base_ms,
            asked: 0,
            now_ms: base_ms,
        }
    }

    /// Called at the start of every device callback with the number of device frames it must produce.
    fn begin(&mut self, device_frames: usize) {
        self.now_ms = self.base_ms + self.asked * 1000 / self.device_rate;
        self.asked += device_frames as u64;
        self.counters.stream_ms.store(self.base_ms + self.asked * 1000 / self.device_rate, Ordering::Relaxed);

        // The device takes its frames in bursts of this size: keep two bursts queued, and never less than the base.
        let burst = (device_frames as f64 * self.step).ceil() as usize;
        let need = PREBUFFER_FRAMES.max(burst * 2).min(RING_FRAMES / 2); // a giant burst cannot be covered anyway
        self.rx.set_limit(limit_for(need));
        if !self.playing && self.rx.queued() >= need {
            // The game mixes by the clock on the wall, so after it stalled it handed over everything it owed at once,
            // and the device was silent meanwhile. Playing all of that would leave every sound late for good (the queue
            // never shrinks while the game keeps pace), so only the newest cushion is kept, plus the game frame that a
            // cold start holds as well (trimming to the bare cushion would leave a recovered stream thinner than a
            // fresh one). A start with no stall has nothing above that, and loses nothing.
            self.rx.discard_to(need + STALE_SLACK_FRAMES);
            self.playing = true;
            self.rx.set_playing(true);
            self.pos = 0.0;
            self.from = [0.0; 2]; // fade in from silence over the first frame
            self.to = self.rx.pop().unwrap_or_default();
        }
    }

    fn next_frame(&mut self) -> [f32; 2] {
        if !self.playing {
            return [0.0; 2];
        }
        let t = self.pos as f32;
        let out = [self.from[0] + (self.to[0] - self.from[0]) * t, self.from[1] + (self.to[1] - self.from[1]) * t];
        self.pos += self.step;
        while self.pos >= 1.0 {
            self.pos -= 1.0;
            self.from = self.to;
            match self.rx.pop() {
                Some(f) => self.to = f,
                None => {
                    // Ran dry: note it once, fall silent, and wait for the buffer to build up again.
                    self.counters.note_underrun(self.now_ms);
                    self.playing = false;
                    self.rx.set_playing(false);
                    self.to = [0.0; 2];
                    break;
                }
            }
        }
        out
    }

    /// Fills one device buffer: resample, clamp, map the stereo pair onto `channels` channels, convert.
    fn fill<T: SizedSample + FromSample<f32>>(&mut self, out: &mut [T], channels: usize) {
        let channels = channels.max(1);
        self.begin(out.len() / channels);
        for frame in out.chunks_mut(channels) {
            let [l, r] = self.next_frame();
            let (l, r) = (sane(l), sane(r));
            match frame {
                [only] => *only = T::from_sample((l + r) * 0.5),
                [left, right, rest @ ..] => {
                    *left = T::from_sample(l);
                    *right = T::from_sample(r);
                    rest.fill(T::EQUILIBRIUM); // the other speakers of a 5.1 or 7.1 card stay quiet
                }
                [] => {}
            }
        }
    }
}

fn sane(x: f32) -> f32 {
    if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) }
}

// ───────────────────────────── the sink ─────────────────────────────

struct Open {
    /// Dropping it closes the device.
    _stream: cpal::Stream,
    tx: Producer,
    /// Set by the stream's error callback when the stream cannot go on.
    failed: Arc<AtomicBool>,
}

/// Plays everything the game mixes through the default sound card. Create it with [`DeviceSink::open`] and hand it to
/// [`Audio::set_sink`](crate::audio::Audio::set_sink).
pub struct DeviceSink {
    open: Option<Open>,
    counters: Arc<Counters>,
    description: String,
    retry_at: Instant,
    backoff: Duration,
}

impl DeviceSink {
    /// Opens the default output device.
    ///
    /// # Errors
    /// No output device, or one that cannot be opened (busy, unsupported format, no sound server). The message is for
    /// the player; the game carries on silent.
    pub fn open() -> Result<DeviceSink, String> {
        let counters = Arc::new(Counters::default());
        let (open, description) = open_stream(&counters)?;
        Ok(DeviceSink {
            open: Some(open),
            counters,
            description,
            retry_at: Instant::now(),
            backoff: Duration::from_secs(2),
        })
    }

    /// The device and format in use, for example `Speakers (48000 Hz, 2 channels, F32)`.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Tries to bring the device back once its retry time has come. A second failure doubles the wait.
    fn try_reopen(&mut self) {
        let now = Instant::now();
        if now < self.retry_at {
            return;
        }
        match open_stream(&self.counters) {
            Ok((open, description)) => {
                eprintln!("[Prism] sound: playing on {description}");
                self.open = Some(open);
                self.description = description;
                self.backoff = Duration::from_secs(2);
            }
            Err(_) => {
                self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
                self.retry_at = now + self.backoff;
            }
        }
    }
}

impl AudioSink for DeviceSink {
    fn write(&mut self, frames: &[f32]) {
        if let Some(open) = &mut self.open {
            if !open.failed.load(Ordering::Relaxed) {
                open.tx.send(frames, &self.counters);
                return;
            }
            eprintln!("[Prism] sound: the output device stopped; looking for it again");
            self.open = None;
            self.retry_at = Instant::now() + self.backoff;
        }
        self.try_reopen();
    }

    fn finish(&mut self) -> io::Result<()> {
        if let Some(what) = self.counters.report() {
            eprintln!("[Prism] sound: {what}");
        }
        Ok(())
    }
}

fn open_stream(counters: &Arc<Counters>) -> Result<(Open, String), String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("no sound output device found")?;
    let name = device.description().map_or_else(|_| "default output".to_owned(), |d| d.name().to_owned());
    let supported = device.default_output_config().map_err(|e| format!("{name}: {e}"))?;
    let format = supported.sample_format();
    let config = supported.config();
    if config.channels == 0 {
        return Err(format!("{name}: the device reports no output channels"));
    }
    let channels = usize::from(config.channels);

    let (tx, rx) = ring(RING_FRAMES);
    let mut pump = Pump::new(rx, config.sample_rate, counters.clone());
    let failed = Arc::new(AtomicBool::new(false));
    let flag = failed.clone();
    let on_error = move |e: cpal::Error| {
        use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
        // A glitch or a reroute to another device keeps the stream alive; anything else means it is finished.
        if !matches!(e.kind(), Xrun | DeviceChanged | RealtimeDenied) {
            flag.store(true, Ordering::Relaxed);
        }
    };

    let built = match format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |d: &mut [f32], _: &cpal::OutputCallbackInfo| pump.fill(d, channels),
            on_error,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            config,
            move |d: &mut [i16], _: &cpal::OutputCallbackInfo| pump.fill(d, channels),
            on_error,
            None,
        ),
        SampleFormat::I32 => device.build_output_stream(
            config,
            move |d: &mut [i32], _: &cpal::OutputCallbackInfo| pump.fill(d, channels),
            on_error,
            None,
        ),
        SampleFormat::U16 => device.build_output_stream(
            config,
            move |d: &mut [u16], _: &cpal::OutputCallbackInfo| pump.fill(d, channels),
            on_error,
            None,
        ),
        other => return Err(format!("{name}: sample format {other:?} is not supported")),
    };
    let stream = built.map_err(|e| format!("{name}: {e}"))?;
    stream.play().map_err(|e| format!("{name}: {e}"))?;
    let description = format!("{name} ({} Hz, {} channels, {format:?})", config.sample_rate, config.channels);
    Ok((Open { _stream: stream, tx, failed }, description))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pump(device_rate: u32) -> (Producer, Pump, Arc<Counters>) {
        let (tx, rx) = ring(RING_FRAMES);
        let counters = Arc::new(Counters::default());
        (tx, Pump::new(rx, device_rate, counters.clone()), counters)
    }

    /// `n` frames of a ramp starting at `from`: left = i * 1e-4, right = -i * 1e-4 (both channels and the order show).
    fn ramp(from: usize, n: usize) -> Vec<f32> {
        (from..from + n).flat_map(|i| [i as f32 * 1e-4, -(i as f32) * 1e-4]).collect()
    }

    #[test]
    fn the_ring_keeps_order_wraps_and_never_splits_a_frame() {
        let (mut tx, mut rx) = ring(8);
        assert_eq!(tx.push(&ramp(0, 5)), 5);
        assert_eq!(tx.push(&[9.0]), 0, "half a frame is not a frame");
        assert_eq!(rx.queued(), 5);
        for i in 0..3 {
            assert_eq!(rx.pop(), Some([i as f32 * 1e-4, -(i as f32) * 1e-4]));
        }
        // 2 queued, room for 6 more (8 frames in all); the indices wrap around the end of the buffer
        assert_eq!(tx.push(&ramp(5, 9)), 6, "only what fits is taken");
        for i in 3..11 {
            assert_eq!(rx.pop(), Some([i as f32 * 1e-4, -(i as f32) * 1e-4]), "frame {i}");
        }
        assert_eq!(rx.pop(), None);
    }

    #[test]
    fn the_producer_stops_at_the_latency_limit_and_keeps_the_oldest_audio() {
        let (mut tx, mut rx) = ring(RING_FRAMES);
        rx.set_limit(100);
        assert_eq!(tx.push(&ramp(0, 500)), 100);
        assert_eq!(tx.push(&ramp(500, 10)), 0, "at the limit nothing more is taken");
        assert_eq!(rx.pop(), Some([0.0, 0.0]), "what was dropped is the newest audio");
        assert_eq!(rx.queued(), 99);
        assert_eq!(tx.push(&ramp(500, 10)), 1, "room for one frame again");
    }

    #[test]
    fn two_threads_see_every_frame_once_and_in_order() {
        const TOTAL: usize = 200_000;
        let (mut tx, mut rx) = ring(1024);
        rx.set_limit(1024);
        let producer = std::thread::spawn(move || {
            let mut sent = 0;
            while sent < TOTAL {
                let n = (TOTAL - sent).min(37);
                let chunk: Vec<f32> = (sent..sent + n).flat_map(|i| [i as f32, i as f32 + 0.5]).collect();
                let taken = tx.push(&chunk); // fewer than offered when the ring is full: the rest is offered again
                sent += taken;
                if taken < n {
                    std::thread::yield_now();
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut next = 0usize;
        while next < TOTAL {
            assert!(Instant::now() < deadline, "stuck at frame {next}");
            match rx.pop() {
                Some([l, r]) => {
                    assert_eq!((l, r), (next as f32, next as f32 + 0.5), "frame {next}");
                    next += 1;
                }
                None => std::thread::yield_now(),
            }
        }
        producer.join().unwrap();
    }

    #[test]
    fn nothing_plays_until_the_prebuffer_is_full_and_then_frames_pass_through_unchanged() {
        let (mut tx, mut p, counters) = pump(OUT_RATE);
        let mut out = [0.0f32; 480 * 2];
        tx.push(&ramp(0, PREBUFFER_FRAMES - 1));
        p.fill(&mut out, 2);
        assert!(out.iter().all(|&x| x == 0.0), "one frame short of the prebuffer: still silent");
        tx.push(&ramp(PREBUFFER_FRAMES - 1, 1));
        p.fill(&mut out, 2);
        // the first frame fades in from silence, then the mixer's frames follow one for one
        assert_eq!(&out[..2], &[0.0, 0.0]);
        let expect = ramp(0, 479);
        assert_eq!(&out[2..], &expect[..], "frames pass through unchanged at the mixer's own rate");
        assert_eq!(counters.underruns.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn running_dry_falls_silent_counts_once_and_restarts_only_after_the_prebuffer_refills() {
        let (mut tx, mut p, counters) = pump(OUT_RATE);
        tx.push(&ramp(0, PREBUFFER_FRAMES + 100));
        let mut out = [1.0f32; 480 * 2];
        for _ in 0..6 {
            p.fill(&mut out, 2); // 2880 frames asked for, 2020 queued
        }
        assert_eq!(counters.underruns.load(Ordering::Relaxed), 1, "one dry spell is one underrun, not one per frame");
        assert!(out.iter().all(|&x| x == 0.0), "and what the device gets meanwhile is silence");
        // a little more audio is not enough to start again
        tx.push(&ramp(0, 100));
        p.fill(&mut out, 2);
        assert!(out.iter().all(|&x| x == 0.0));
        // a full prebuffer is
        tx.push(&ramp(0, PREBUFFER_FRAMES));
        p.fill(&mut out, 2);
        assert!(out.iter().any(|&x| x != 0.0));
        assert_eq!(counters.underruns.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_slow_device_callback_makes_the_pump_keep_two_bursts_queued() {
        let (mut tx, mut p, _) = pump(OUT_RATE);
        tx.push(&ramp(0, PREBUFFER_FRAMES + 600)); // enough for the base prebuffer, not for 2 x 2520
        let mut out = vec![1.0f32; 2520 * 2];
        p.fill(&mut out, 2);
        assert!(out.iter().all(|&x| x == 0.0), "a callback this big waits for twice its size to be queued");
    }

    #[test]
    fn a_device_at_another_rate_gets_the_stream_interpolated_not_stepped() {
        let (mut tx, mut p, _) = pump(44_100);
        tx.push(&ramp(0, 4000));
        let mut out = vec![0.0f32; 1500 * 2];
        p.fill(&mut out, 2);
        let step = f64::from(OUT_RATE) / 44_100.0;
        for k in 2..1500 {
            // device frame k sits at mixer position k * step, one frame late (the fade-in frame); a ramp
            // interpolates exactly, so a straight line comes out as a straight line
            let want = ((k as f64) * step - 1.0) * 1e-4;
            assert!((f64::from(out[k * 2]) - want).abs() < 2e-6, "frame {k}: {} vs {want}", out[k * 2]);
            assert!((f64::from(out[k * 2 + 1]) + want).abs() < 2e-6);
        }
    }

    #[test]
    fn the_stereo_pair_lands_on_the_first_two_channels_and_mono_gets_the_average() {
        let frames: Vec<f32> = [0.5f32, -0.1].repeat(PREBUFFER_FRAMES + 200);

        let (mut tx, mut p, _) = pump(OUT_RATE);
        tx.push(&frames);
        let mut six = [7i16; 6 * 100];
        p.fill(&mut six, 6);
        let tail = &six[6 * 50..6 * 51];
        assert!((i32::from(tail[0]) - 16384).abs() <= 2 && (i32::from(tail[1]) + 3277).abs() <= 2, "{tail:?}");
        assert_eq!(&tail[2..], &[0, 0, 0, 0], "the other four speakers stay at silence");

        let (mut tx, mut p, _) = pump(OUT_RATE);
        tx.push(&frames);
        let mut mono = [0.0f32; 100];
        p.fill(&mut mono, 1);
        assert!((mono[50] - 0.2).abs() < 1e-6, "{}", mono[50]);
    }

    #[test]
    fn samples_are_clamped_and_unsigned_silence_is_the_middle() {
        let (mut tx, mut p, _) = pump(OUT_RATE);
        tx.push(&[3.0f32, -3.0].repeat(PREBUFFER_FRAMES + 10));
        let mut out = [0i16; 2 * 64];
        p.fill(&mut out, 2);
        assert!(out[20] >= i16::MAX - 1 && out[21] <= i16::MIN + 1, "{} {}", out[20], out[21]);

        let (_, mut p, _) = pump(OUT_RATE);
        let mut quiet = [0u16; 8];
        p.fill(&mut quiet, 2);
        assert_eq!(quiet, [32768; 8], "silence in an unsigned format is the middle of the range, not 0");

        let (mut tx, mut p, _) = pump(OUT_RATE);
        tx.push(&[f32::NAN, f32::INFINITY].repeat(PREBUFFER_FRAMES + 10));
        let mut odd = [1.0f32; 2 * 64];
        p.fill(&mut odd, 2);
        assert!(odd.iter().all(|x| x.is_finite() && x.abs() <= 1.0), "a bad sample never reaches the speakers");
    }

    /// The game and the device on one virtual clock (microseconds), with the real ring and pump between them.
    ///
    /// The game does what the engine does: once per frame it hands the sink the sound of the time since its last frame
    /// (`Audio::advance` with the frame's real time, which the engine caps at `max_frame_dt`, 0.1 s). The device calls
    /// back every `burst` frames. A stall holds the game's frames back; the device does not wait for it.
    struct Sim {
        tx: Producer,
        pump: Pump,
        counters: Arc<Counters>,
        burst: usize,
        game_us: u64,
        device_us: u64,
        last_frame_us: u64,
        due: f64,
        /// The most and the fewest frames queued after any callback since `watch_from_us`.
        highest_queue: usize,
        lowest_queue: usize,
        watch_from_us: u64,
    }

    impl Sim {
        const FRAME_US: u64 = 16_667;

        fn new(burst: usize) -> Sim {
            let (tx, rx) = ring(RING_FRAMES);
            let counters = Arc::new(Counters::default());
            let pump = Pump::new(rx, OUT_RATE, counters.clone());
            Sim {
                tx,
                pump,
                counters,
                burst,
                game_us: Self::FRAME_US,
                device_us: 0,
                last_frame_us: 0,
                due: 0.0,
                highest_queue: 0,
                lowest_queue: usize::MAX,
                watch_from_us: u64::MAX,
            }
        }

        /// Runs the clock to `end_us`. Game frames that would start inside `stall` wait until it is over.
        fn run(&mut self, end_us: u64, stall: Option<(u64, u64)>) {
            let period = (self.burst as u64 * 1_000_000) / u64::from(OUT_RATE);
            let mut out = vec![0.0f32; self.burst * 2];
            loop {
                if let Some((from, len)) = stall
                    && self.game_us >= from
                    && self.game_us < from + len
                {
                    self.game_us = from + len;
                }
                let next = self.game_us.min(self.device_us);
                if next > end_us {
                    break;
                }
                if self.game_us <= self.device_us {
                    let dt = ((self.game_us - self.last_frame_us) as f64 / 1e6).min(0.1);
                    self.last_frame_us = self.game_us;
                    self.due += dt * f64::from(OUT_RATE);
                    let n = self.due.floor();
                    self.due -= n;
                    let mut left = n as usize;
                    while left > 0 {
                        let k = left.min(1024);
                        self.tx.send(&vec![0.1f32; k * 2], &self.counters);
                        left -= k;
                    }
                    self.game_us += Self::FRAME_US;
                } else {
                    self.pump.fill(&mut out, 2);
                    if self.device_us >= self.watch_from_us {
                        let queued = self.pump.rx.queued();
                        self.highest_queue = self.highest_queue.max(queued);
                        self.lowest_queue = self.lowest_queue.min(queued);
                    }
                    self.device_us += period;
                }
            }
        }
    }

    #[test]
    fn the_consumer_can_skip_the_oldest_frames_and_the_producer_sees_the_room() {
        let (mut tx, mut rx) = ring(8);
        assert_eq!(tx.push(&ramp(0, 8)), 8);
        assert_eq!(tx.push(&ramp(8, 1)), 0, "full");
        assert_eq!(rx.discard_to(20), 0, "fewer than asked to keep: nothing to skip");
        assert_eq!(rx.discard_to(3), 5);
        assert_eq!(rx.queued(), 3);
        assert_eq!(rx.pop(), Some([5.0 * 1e-4, -5.0 * 1e-4]), "what is left is the newest, in order");
        assert_eq!(tx.push(&ramp(8, 6)), 6, "the skipped frames are room again, across the wrap of the buffer");
        for i in [6, 7, 8, 9, 10, 11, 12, 13] {
            assert_eq!(rx.pop(), Some([i as f32 * 1e-4, -(i as f32) * 1e-4]), "frame {i}");
        }
        assert_eq!(rx.pop(), None);
    }

    #[test]
    fn only_dry_spells_that_matter_are_reported_and_each_has_its_time() {
        let c = Counters::default();
        assert_eq!(c.report(), None, "a quiet run says nothing");
        c.stream_ms.store(60_000, Ordering::Relaxed);
        c.note_underrun(180); // the window opening
        c.note_underrun(59_700); // the window closing
        assert_eq!(
            c.report(),
            None,
            "the first {WARMUP_MS} ms and the last {COOLDOWN_MS} ms are not the sound's fault"
        );
        c.note_underrun(12_345);
        assert_eq!(c.report().as_deref(), Some("the device ran dry 1 time(s) (at 12.3 s)"));
        c.note_underrun(40_000);
        assert_eq!(c.report().as_deref(), Some("the device ran dry 2 time(s) (at 12.3 s, 40.0 s)"));
        c.dropped.store(261, Ordering::Relaxed);
        assert_eq!(
            c.report().as_deref(),
            Some("the device ran dry 2 time(s) (at 12.3 s, 40.0 s) and 261 frame(s) of audio were dropped")
        );
        let d = Counters::default();
        d.dropped.store(5, Ordering::Relaxed);
        assert_eq!(
            d.report().as_deref(),
            Some("5 frame(s) of audio were dropped"),
            "drops are never excused by the clock"
        );
    }

    #[test]
    fn a_run_that_dries_out_again_and_again_is_reported_even_past_the_log() {
        let c = Counters::default();
        c.stream_ms.store(100_000, Ordering::Relaxed);
        for i in 0..20 {
            c.note_underrun(10_000 + i * 1000);
        }
        let line = c.report().unwrap();
        assert!(line.starts_with("the device ran dry 20 time(s) (at 10.0 s, "), "{line}");
        assert!(line.ends_with(", and more)"), "{line}");
        // so many dry spells at the very start and end are still spells
        let d = Counters::default();
        d.stream_ms.store(100_000, Ordering::Relaxed);
        for _ in 0..12 {
            d.note_underrun(100);
        }
        assert_eq!(
            d.report().as_deref(),
            Some("the device ran dry 4 time(s)"),
            "the 8 logged were at the start; 4 were not logged"
        );
    }

    #[test]
    fn a_game_that_opens_and_closes_its_window_slowly_reports_nothing_but_a_stall_in_the_middle_does() {
        // 100 ms hitch right after the first sound starts playing (about 70 ms in), and one over the last 400 ms
        // (the game stopped feeding; the stream ran on to the end)
        for (stall, name) in [((60_000, 100_000), "opening"), ((5_700_000, 400_000), "closing")] {
            let mut sim = Sim::new(480);
            sim.run(6_000_000, Some(stall));
            assert_eq!(sim.counters.underruns.load(Ordering::Relaxed), 1, "{name}: the device did run dry");
            assert_eq!(sim.counters.report(), None, "{name}: but a clean run prints nothing");
        }
        let mut sim = Sim::new(480);
        sim.run(8_000_000, Some((5_000_000, 100_000)));
        let line = sim.counters.report().expect("a hitch in the middle of play is reported");
        assert!(line.starts_with("the device ran dry 1 time(s) (at 5."), "{line}");
        assert!(!line.contains("dropped"), "{line}");
    }

    #[test]
    fn a_device_that_starts_late_costs_sound_nobody_was_listening_to_and_that_is_not_called_dropped() {
        // WASAPI can take a while to call back for the first time. The game feeds the ring by the clock meanwhile; once
        // it holds 122 ms (the latency limit) what does not fit is thrown away, with nothing playing to miss it.
        for late_ms in [60u64, 150, 250] {
            let mut sim = Sim::new(480);
            sim.device_us = late_ms * 1000;
            sim.watch_from_us = 4_500_000;
            sim.run(6_000_000, None);
            let idle = sim.counters.idle_dropped.load(Ordering::Relaxed);
            eprintln!(
                "first callback at {late_ms} ms: {idle} frames did not fit, queue later {}..{}",
                sim.lowest_queue, sim.highest_queue
            );
            if late_ms >= 150 {
                assert!(idle > 0, "{late_ms} ms: the scenario must really overflow the ring, or this proves nothing");
            }
            assert_eq!(sim.counters.dropped.load(Ordering::Relaxed), 0, "{late_ms} ms");
            assert_eq!(sim.counters.underruns.load(Ordering::Relaxed), 0, "{late_ms} ms");
            assert_eq!(sim.counters.report(), None, "{late_ms} ms: a clean run prints nothing");
            // and it is not left late: the queue is the cushion, as after any other start
            assert!(
                sim.highest_queue <= PREBUFFER_FRAMES + STALE_SLACK_FRAMES + 800 + 480,
                "{late_ms} ms: {}",
                sim.highest_queue
            );
        }
    }

    #[test]
    fn a_device_that_never_starts_is_reported_and_a_real_overrun_while_playing_counts_as_dropped() {
        let mut sim = Sim::new(480);
        sim.device_us = 3_000_000; // no callback for the first 3 s
        sim.run(5_000_000, None);
        let line = sim.counters.report().expect("2.9 s of sound thrown away is not nothing");
        assert!(line.contains("s of sound was thrown away while the device was not playing"), "{line}");
        assert!(!line.contains("dropped"), "{line}");

        // the device is playing and the game writes more than the latency limit allows: that is dropped sound
        let (mut tx, mut p, counters) = pump(OUT_RATE);
        tx.send(&ramp(0, PREBUFFER_FRAMES), &counters);
        let mut out = [0.0f32; 480 * 2];
        p.fill(&mut out, 2);
        assert!(out.iter().any(|&x| x != 0.0), "playing");
        tx.send(&ramp(0, 20_000), &counters);
        assert!(counters.dropped.load(Ordering::Relaxed) > 10_000);
        assert_eq!(counters.idle_dropped.load(Ordering::Relaxed), 0);
        assert!(counters.report().unwrap().contains("frame(s) of audio were dropped"));
    }

    #[test]
    fn a_steady_game_never_runs_the_device_dry_or_drops_anything() {
        for burst in [256, 480, 1024] {
            let mut sim = Sim::new(burst);
            sim.watch_from_us = 2_500_000;
            sim.run(5_000_000, None);
            eprintln!("burst {burst}: no stall, queue up to {} frames", sim.highest_queue);
            assert_eq!(sim.counters.underruns.load(Ordering::Relaxed), 0, "burst {burst}");
            assert_eq!(sim.counters.dropped.load(Ordering::Relaxed), 0, "burst {burst}");
        }
    }

    #[test]
    fn a_stall_makes_one_gap_and_does_not_leave_the_sound_late_afterwards() {
        // Hitches of 60 ms to 2 s at 1 s into the run: the first frames of a window, a click held on its close button,
        // a window being dragged. (The game's own catch-up is capped at 0.1 s, like the engine's `max_frame_dt`.)
        for burst in [480, 1024] {
            // the same game with no stall at all: what a cold start leaves queued
            let mut control = Sim::new(burst);
            control.watch_from_us = 4_500_000;
            control.run(6_000_000, None);
            for stall_ms in [60u64, 100, 300, 2000] {
                let mut sim = Sim::new(burst);
                sim.watch_from_us = 4_500_000;
                sim.run(6_000_000, Some((1_000_000, stall_ms * 1000)));
                let dry = sim.counters.underruns.load(Ordering::Relaxed);
                let dropped = sim.counters.dropped.load(Ordering::Relaxed);
                let what = format!("burst {burst}, stall {stall_ms} ms");
                eprintln!(
                    "{what}: ran dry {dry}x, dropped {dropped}, queue long after: {}..{} frames (cold start: {}..{})",
                    sim.lowest_queue, sim.highest_queue, control.lowest_queue, control.highest_queue
                );
                assert_eq!(dry, 1, "{what}: a hitch is one dry spell");
                assert_eq!(dropped, 0, "{what}: and nothing is thrown away because the ring was full");
                // Not late: the cushion (40 ms, or two device bursts) plus the frame being written and one burst in
                // flight. Playing the audio made during the stall, late, used to leave 87 ms behind for good.
                let late = PREBUFFER_FRAMES.max(burst * 2) + 800 + burst;
                assert!(
                    sim.highest_queue <= late,
                    "{what}: {} frames still queued 3.5 s later (should be at most {late})",
                    sim.highest_queue
                );
                // And not thin either: a recovered stream must ride out a late frame as well as a fresh one does.
                assert!(
                    sim.lowest_queue + burst >= control.lowest_queue,
                    "{what}: down to {} frames queued (a cold start keeps {})",
                    sim.lowest_queue,
                    control.lowest_queue
                );
            }
        }
    }

    /// Needs a sound card and plays a half-second beep: `cargo test -p prism --lib a_beep -- --ignored --nocapture`.
    #[test]
    #[ignore = "plays a sound on the real sound card"]
    fn a_beep_comes_out_of_the_real_sound_card() {
        let mut sink = match DeviceSink::open() {
            Ok(s) => s,
            Err(e) => panic!("could not open the sound card: {e}"),
        };
        eprintln!("playing on {}", sink.description());
        let mut phase = 0u32;
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(600) {
            let chunk: Vec<f32> = (0..800)
                .flat_map(|_| {
                    phase = (phase + 1) % (OUT_RATE / 440);
                    let s = crate::fmath::sin(phase as f32 / (OUT_RATE / 440) as f32 * crate::types::PI * 2.0) * 0.2;
                    [s, s]
                })
                .collect();
            sink.write(&chunk);
            std::thread::sleep(Duration::from_micros(16_667)); // one game frame, as the engine would
        }
        sink.finish().unwrap();
    }
}
