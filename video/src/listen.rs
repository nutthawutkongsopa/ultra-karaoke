//! A few seconds of sound on the player's output device, made while the window goes on.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

pub const SECS: f64 = 15.0;

pub struct Listening {
    /// The second of the song it began at.
    pub from: f64,
    /// The choices it was made with.
    pub with: (bool, usize),
    device: cpal::Device,
    config: cpal::SupportedStreamConfig,
    rx: Receiver<Result<Vec<f32>, String>>,
    playing: Option<Playing>,
}

struct Playing {
    _stream: cpal::Stream,
    /// Frames that went out, of so many.
    gone: Arc<AtomicUsize>,
    all: usize,
}

impl Listening {
    /// `make`: the sound (stereo) at a sample rate; called on a thread of its own.
    pub fn start(device: &str, from: f64, with: (bool, usize), ctx: &egui::Context, make: impl FnOnce(u32) -> Result<Vec<f32>, String> + Send + 'static) -> Result<Self, String> {
        let host = cpal::default_host();
        let chosen = host.output_devices().ok().and_then(|mut all| all.find(|d| !device.is_empty() && d.to_string() == device));
        let device = chosen.or_else(|| host.default_output_device()).ok_or("ไม่พบอุปกรณ์เสียงออก")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let (rate, ctx, (tx, rx)) = (config.sample_rate(), ctx.clone(), channel());
        std::thread::spawn(move || {
            let _ = tx.send(make(rate));
            ctx.request_repaint();
        });
        Ok(Listening { from, with, device, config, rx, playing: None })
    }

    pub fn ready(&self) -> bool {
        self.playing.is_some()
    }

    /// The second of the song heard now; `None` = it is over.
    pub fn poll(&mut self) -> Result<Option<f64>, String> {
        if self.playing.is_none() {
            match self.rx.try_recv() {
                Ok(sound) => self.playing = Some(self.play(sound?)?),
                Err(TryRecvError::Empty) => return Ok(Some(self.from)),
                Err(TryRecvError::Disconnected) => return Err("เตรียมเสียงไม่สำเร็จ".into()),
            }
        }
        let gone = self.playing.as_ref().map_or((0, 0), |p| (p.gone.load(Ordering::Relaxed), p.all));
        Ok((gone.0 < gone.1).then(|| self.from + gone.0 as f64 / f64::from(self.config.sample_rate())))
    }

    fn play(&self, mut sound: Vec<f32>) -> Result<Playing, String> {
        let all = sound.len() / 2;
        // not cut off at the end
        let fade = (self.config.sample_rate() as usize / 2).min(all);
        for (i, frame) in sound.as_chunks_mut::<2>().0[all - fade..].iter_mut().enumerate() {
            *frame = frame.map(|v| v * (1.0 - i as f32 / fade as f32));
        }
        let gone = Arc::new(AtomicUsize::new(0));
        let (config, channels) = (self.config.config(), self.config.channels() as usize);
        let at = gone.clone();
        let next = move || {
            let i = at.fetch_add(1, Ordering::Relaxed);
            sound.as_chunks::<2>().0.get(i).map_or([0.0; 2], |f| f.map(|v| v.clamp(-1.0, 1.0)))
        };
        let failed = |e: cpal::Error| eprintln!("audio: {e}");
        let stream = match self.config.sample_format() {
            cpal::SampleFormat::F32 => self.device.build_output_stream(
                config,
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    for frame in out.chunks_mut(channels) {
                        let s = next();
                        frame.iter_mut().enumerate().for_each(|(i, v)| *v = s[i % 2]);
                    }
                },
                failed,
                None,
            ),
            cpal::SampleFormat::I16 => self.device.build_output_stream(
                config,
                move |out: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    for frame in out.chunks_mut(channels) {
                        let s = next();
                        frame.iter_mut().enumerate().for_each(|(i, v)| *v = (s[i % 2] * i16::MAX as f32) as i16);
                    }
                },
                failed,
                None,
            ),
            f => return Err(format!("unsupported audio sample format {f}")),
        }
        .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Playing { _stream: stream, gone, all })
    }
}
