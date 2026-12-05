//! Audio input through cpal (WASAPI shared mode on Windows). The driver's callback
//! only converts samples to mono f32 and pushes them into a fixed-size lock-free ring;
//! it never allocates, locks or blocks. If the ring is ever full the samples are
//! dropped and counted rather than waited for.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

/// Seconds of audio the ring can hold if processing stalls (e.g. a slow disk).
const RING_SECONDS: usize = 20;

pub struct Capture {
    /// None for a WAV file played in as if live (testing).
    _stream: Option<cpal::Stream>,
    pub name: String,
    pub rate: u32,
    pub channels: u16,
    pub consumer: rtrb::Consumer<f32>,
    /// Frames delivered by the driver so far.
    pub captured: Arc<AtomicU64>,
    /// Frames dropped because the ring was full.
    pub dropped: Arc<AtomicU64>,
    pub errors: crossbeam_channel::Receiver<String>,
}

pub struct InputInfo {
    pub name: String,
    pub channels: u16,
    pub rate: u32,
    pub is_default: bool,
}

fn device_name(d: &cpal::Device) -> String {
    d.description()
        .map(|desc| desc.name().to_owned())
        .unwrap_or_else(|_| "(unnamed device)".into())
}

/// Every input device, default first.
pub fn inputs() -> Result<Vec<InputInfo>, String> {
    let host = cpal::default_host();
    let default = host.default_input_device().map(|d| device_name(&d));
    let mut out: Vec<InputInfo> = host
        .input_devices()
        .map_err(|e| format!("couldn't list audio inputs: {e}"))?
        .filter_map(|d| {
            let cfg = d.default_input_config().ok()?;
            let name = device_name(&d);
            Some(InputInfo {
                is_default: default.as_deref() == Some(name.as_str()),
                name,
                channels: cfg.channels(),
                rate: cfg.sample_rate(),
            })
        })
        .collect();
    out.sort_by_key(|i| !i.is_default);
    Ok(out)
}

/// Open an input. `device`: a number from [`inputs`] (1-based) or part of a name;
/// `None` is the default input. `channel`: 1-based, or 0 to mix all channels.
pub fn open(device: Option<&str>, channel: u16) -> Result<Capture, String> {
    let host = cpal::default_host();
    let dev = match device {
        None => host
            .default_input_device()
            .ok_or("this PC has no default audio input")?,
        Some(want) => {
            let list = inputs()?;
            let name = match want.trim().parse::<usize>() {
                Ok(n) if (1..=list.len()).contains(&n) => list[n - 1].name.clone(),
                _ => list
                    .iter()
                    .find(|i| i.name.to_lowercase().contains(&want.to_lowercase()))
                    .map(|i| i.name.clone())
                    .ok_or_else(|| format!("no audio input matches \"{want}\""))?,
            };
            host.input_devices()
                .map_err(|e| e.to_string())?
                .find(|d| device_name(d) == name)
                .ok_or_else(|| format!("audio input \"{name}\" went away"))?
        }
    };
    let name = device_name(&dev);
    let supported = dev
        .default_input_config()
        .map_err(|e| format!("{name}: no usable input format ({e})"))?;
    let channels = supported.channels();
    if channel > channels {
        return Err(format!(
            "{name} has {channels} channel(s); channel {channel} doesn't exist"
        ));
    }
    let rate = supported.sample_rate();
    let (producer, consumer) = rtrb::RingBuffer::new(rate as usize * RING_SECONDS);
    let captured = Arc::new(AtomicU64::new(0));
    let dropped = Arc::new(AtomicU64::new(0));
    let (err_tx, errors) = crossbeam_channel::bounded(64);
    let config: cpal::StreamConfig = supported.config();
    let format = supported.sample_format();
    let ctx = Ctx {
        producer,
        channels: channels as usize,
        channel: channel as usize,
        captured: captured.clone(),
        dropped: dropped.clone(),
    };
    let on_error = move |e: cpal::Error| {
        let _ = err_tx.try_send(e.to_string());
    };
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&dev, config, ctx, on_error),
        SampleFormat::I16 => build::<i16>(&dev, config, ctx, on_error),
        SampleFormat::I32 => build::<i32>(&dev, config, ctx, on_error),
        SampleFormat::U16 => build::<u16>(&dev, config, ctx, on_error),
        SampleFormat::I8 => build::<i8>(&dev, config, ctx, on_error),
        SampleFormat::U8 => build::<u8>(&dev, config, ctx, on_error),
        SampleFormat::F64 => build::<f64>(&dev, config, ctx, on_error),
        other => return Err(format!("{name}: sample format {other} isn't supported")),
    }
    .map_err(|e| format!("couldn't open {name}: {e}"))?;
    stream
        .play()
        .map_err(|e| format!("couldn't start {name}: {e}"))?;
    Ok(Capture {
        _stream: Some(stream),
        name,
        rate,
        channels,
        consumer,
        captured,
        dropped,
        errors,
    })
}

struct Ctx {
    producer: rtrb::Producer<f32>,
    channels: usize,
    channel: usize,
    captured: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
}

fn build<T>(
    dev: &cpal::Device,
    config: cpal::StreamConfig,
    mut ctx: Ctx,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    dev.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let ch = ctx.channels.max(1);
            let mut lost = 0u64;
            for frame in data.chunks_exact(ch) {
                let v = if ctx.channel == 0 {
                    frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / ch as f32
                } else {
                    frame[ctx.channel - 1].to_sample::<f32>()
                };
                if ctx.producer.push(v).is_err() {
                    lost += 1;
                }
            }
            ctx.captured
                .fetch_add((data.len() / ch) as u64, Ordering::Relaxed);
            if lost > 0 {
                ctx.dropped.fetch_add(lost, Ordering::Relaxed);
            }
        },
        on_error,
        None,
    )
}

/// Play a WAV file in at real-time pace as if it came from an input (for testing
/// pipe mode without a sound card). It goes quiet at the end of the file.
pub fn from_wav(path: &std::path::Path) -> Result<Capture, String> {
    let mut r = hound::WavReader::open(path)
        .map_err(|e| format!("couldn't open {}: {e}", path.display()))?;
    let spec = r.spec();
    let ch = usize::from(spec.channels.max(1));
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample.max(1) - 1)) as f32;
            r.samples::<i32>()
                .filter_map(Result::ok)
                .map(|v| v as f32 / scale)
                .collect()
        }
    };
    let mono: Vec<f32> = raw
        .chunks_exact(ch)
        .map(|f| f.iter().sum::<f32>() / ch as f32)
        .collect();
    let rate = spec.sample_rate;
    let (mut producer, consumer) = rtrb::RingBuffer::new(rate as usize * RING_SECONDS);
    let captured = Arc::new(AtomicU64::new(0));
    let dropped = Arc::new(AtomicU64::new(0));
    let (_err_tx, errors) = crossbeam_channel::bounded(1);
    let c = captured.clone();
    let chunk = (rate as usize / 50).max(1);
    std::thread::Builder::new()
        .name("wav-input".into())
        .spawn(move || {
            let start = std::time::Instant::now();
            for (i, part) in mono.chunks(chunk).enumerate() {
                let due = std::time::Duration::from_secs_f64((i * chunk) as f64 / f64::from(rate));
                if let Some(wait) = due.checked_sub(start.elapsed()) {
                    std::thread::sleep(wait);
                }
                if producer.is_abandoned() {
                    return;
                }
                for v in part {
                    let _ = producer.push(*v);
                }
                c.fetch_add(part.len() as u64, Ordering::Relaxed);
            }
        })
        .map_err(|e| format!("couldn't start the WAV input: {e}"))?;
    Ok(Capture {
        _stream: None,
        name: format!("WAV {}", path.display()),
        rate,
        channels: spec.channels,
        consumer,
        captured,
        dropped,
        errors,
    })
}
