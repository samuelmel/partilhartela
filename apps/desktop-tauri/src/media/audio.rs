// Áudio do sistema via WASAPI loopback. O dispositivo de *render* é aberto como
// captura (Direction::Capture), que é como o Windows expõe o loopback.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wasapi::{initialize_mta, AudioClient, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

/// De onde sai o som transmitido.
#[derive(Clone, Copy)]
pub enum AudioSource {
    /// Tudo o que toca no dispositivo padrão.
    System,
    /// Só o aplicativo (e seus processos filhos).
    Application(u32),
    /// Tudo menos o aplicativo (ex.: o Discord, para não devolver a voz dos amigos).
    SystemExcluding(u32),
}

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
const BYTES_PER_SAMPLE: usize = 4; // f32
const CHUNK_FRAMES: usize = 480; // 10 ms

pub fn run_loopback(source: AudioSource, stop: Arc<AtomicBool>, muted: Arc<AtomicBool>, tx: tokio::sync::mpsc::Sender<Vec<i16>>) -> Result<(), String> {
    capture(source, stop, muted, tx).map_err(|error| format!("Não foi possível capturar o som: {error}"))
}

fn capture(source: AudioSource, stop: Arc<AtomicBool>, muted: Arc<AtomicBool>, tx: tokio::sync::mpsc::Sender<Vec<i16>>) -> Result<(), Box<dyn std::error::Error>> {
    let _ = initialize_mta();

    let format = WaveFormat::new(32, 32, &SampleType::Float, SAMPLE_RATE as usize, CHANNELS as usize, None);
    let (mut client, mode) = match source {
        AudioSource::System => {
            let enumerator = DeviceEnumerator::new()?;
            let device = enumerator.get_default_device(&Direction::Render)?;
            let client = device.get_iaudioclient()?;
            let (default_period, min_period) = client.get_device_period()?;
            let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: min_period.max(default_period) };
            (client, mode)
        }
        AudioSource::Application(pid) | AudioSource::SystemExcluding(pid) => {
            let include_tree = matches!(source, AudioSource::Application(_));
            let client = AudioClient::new_application_loopback_client(pid, include_tree).map_err(|error| {
                format!("O Windows não liberou o som por aplicativo ({error}). Isso exige o Windows 10 versão 2004 ou mais novo.")
            })?;
            (client, StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 200_000 })
        }
    };
    client.initialize_client(&format, &Direction::Capture, &mode)?;

    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    let mut queue: VecDeque<u8> = VecDeque::new();
    let chunk_bytes = BYTES_PER_SAMPLE * CHANNELS as usize * CHUNK_FRAMES;
    client.start_stream()?;

    while !stop.load(Ordering::Relaxed) {
        let _ = capture.read_from_device_to_deque(&mut queue);

        while queue.len() >= chunk_bytes {
            if muted.load(Ordering::Relaxed) {
                queue.drain(..chunk_bytes);
                continue;
            }

            let mut samples = Vec::with_capacity(CHUNK_FRAMES * CHANNELS as usize);
            for _ in 0..CHUNK_FRAMES * CHANNELS as usize {
                let bytes = [
                    queue.pop_front().unwrap(),
                    queue.pop_front().unwrap(),
                    queue.pop_front().unwrap(),
                    queue.pop_front().unwrap(),
                ];
                let sample = f32::from_le_bytes(bytes);
                samples.push((sample.clamp(-1.0, 1.0) * 32767.0) as i16);
            }

            if tx.blocking_send(samples).is_err() {
                client.stop_stream().ok();
                return Ok(());
            }
        }

        // Timeout aqui é normal quando a tela está em silêncio.
        let _ = event.wait_for_event(200);
    }

    client.stop_stream().ok();
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChimeKind {
    Start,
    Stop,
}

struct StreamState {
    queue: VecDeque<i16>,
    volume: f32,
    muted: bool,
}

impl StreamState {
    fn new(default_volume: f32) -> Self {
        Self {
            queue: VecDeque::new(),
            volume: default_volume.clamp(0.0, 1.0),
            muted: false,
        }
    }
}

#[derive(Clone)]
pub struct AudioStreamHandle {
    identity: String,
    mixer: Arc<AudioPlaybackMixer>,
}

impl AudioStreamHandle {
    pub fn push_pcm_i16(&self, samples: &[i16]) {
        self.mixer.push_pcm_i16(&self.identity, samples);
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }
}

struct MixerState {
    streams: HashMap<String, StreamState>,
    default_volume: f32,
    chime_queue: VecDeque<i16>,
    stop: bool,
}

pub struct AudioPlaybackMixer {
    state: Mutex<MixerState>,
    self_weak: Mutex<std::sync::Weak<AudioPlaybackMixer>>,
}

impl AudioPlaybackMixer {
    pub fn new() -> std::sync::Arc<Self> {
        let mixer = Arc::new(Self {
            state: Mutex::new(MixerState {
                streams: HashMap::new(),
                default_volume: 1.0,
                chime_queue: VecDeque::new(),
                stop: false,
            }),
            self_weak: Mutex::new(std::sync::Weak::new()),
        });
        {
            let mut weak = mixer.self_weak.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *weak = Arc::downgrade(&mixer);
        }

        let thread_mixer = Arc::clone(&mixer);
        std::thread::Builder::new()
            .name("partilhartela-audio-out".to_owned())
            .spawn(move || {
                if let Err(error) = run_render_loop(thread_mixer) {
                    eprintln!("[PartilharTela] Saida de audio indisponivel: {error}");
                }
            })
            .map(|_| ())
            .unwrap_or_else(|error| {
                eprintln!("[PartilharTela] Nao foi possivel iniciar thread de audio: {error}");
            });

        mixer
    }

    pub fn add_stream(&self, identity: &str) -> AudioStreamHandle {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let default_volume = state.default_volume;
        state
            .streams
            .entry(identity.to_owned())
            .or_insert_with(|| StreamState::new(default_volume));
        drop(state);
        let mixer = self
            .self_weak
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .upgrade()
            .expect("AudioPlaybackMixer weak self missing");
        AudioStreamHandle {
            identity: identity.to_owned(),
            mixer,
        }
    }

    pub fn remove_stream(&self, identity: &str) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.streams.remove(identity);
    }

    pub fn clear_streams(&self) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.streams.clear();
    }

    pub fn set_participant_volume(&self, identity: &str, volume: f32, muted: bool) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let default_volume = state.default_volume;
        let entry = state
            .streams
            .entry(identity.to_owned())
            .or_insert_with(|| StreamState::new(default_volume));
        entry.volume = volume.clamp(0.0, 1.0);
        entry.muted = muted;
    }

    pub fn set_default_volume(&self, volume: f32) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.default_volume = volume.clamp(0.0, 1.0);
    }

    pub fn play_chime(&self, kind: ChimeKind) {
        let samples = synth_chime(kind);
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.chime_queue.extend(samples);
        // evita acumulo excessivo de chimes
        let max_samples = (SAMPLE_RATE as usize) * (CHANNELS as usize) * 2;
        while state.chime_queue.len() > max_samples {
            state.chime_queue.pop_front();
        }
    }

    fn push_pcm_i16(&self, identity: &str, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let default_volume = state.default_volume;
        let entry = state
            .streams
            .entry(identity.to_owned())
            .or_insert_with(|| StreamState::new(default_volume));
        entry.queue.extend(samples.iter().copied());
        // 12_000 frames (250ms) stereo intercalado = 24_000 samples
        let max_samples = 12_000usize * (CHANNELS as usize);
        if entry.queue.len() > max_samples {
            let drop = entry.queue.len() - max_samples;
            entry.queue.drain(..drop);
        }
    }

    fn take_mixed_chunk(&self, frames: usize) -> Vec<i16> {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let sample_count = frames * (CHANNELS as usize);
        let mut mixed = vec![0.0f32; sample_count];

        for stream in state.streams.values_mut() {
            if stream.muted || stream.volume <= 0.0 {
                // descarta o tempo correspondente para manter sincronia
                let drain = sample_count.min(stream.queue.len());
                if drain > 0 {
                    stream.queue.drain(..drain);
                }
                continue;
            }
            for (i, mix_sample) in mixed.iter_mut().enumerate() {
                if let Some(sample) = stream.queue.pop_front() {
                    *mix_sample += (sample as f32 / 32767.0) * stream.volume;
                } else {
                    break;
                }
            }
        }

        for (i, mix_sample) in mixed.iter_mut().enumerate() {
            if let Some(chime) = state.chime_queue.pop_front() {
                *mix_sample += chime as f32 / 32767.0;
            } else {
                let _ = i;
            }
        }

        mixed
            .into_iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect()
    }

    fn is_stopped(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.stop
    }
}

impl Drop for AudioPlaybackMixer {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.stop = true;
        }
    }
}

fn synth_chime(kind: ChimeKind) -> Vec<i16> {
    let freqs: [f32; 2] = match kind {
        ChimeKind::Start => [587.33, 880.0],
        ChimeKind::Stop => [880.0, 587.33],
    };
    let note_duration = 0.5f32;
    let attack = 0.02f32;
    let peak_gain = 0.16f32;
    let note_samples = (SAMPLE_RATE as f32 * note_duration) as usize;
    let mut out = Vec::with_capacity(note_samples * 2 * (CHANNELS as usize));
    for &freq in &freqs {
        for n in 0..note_samples {
            let t = n as f32 / SAMPLE_RATE as f32;
            let env = if t < attack {
                t / attack
            } else {
                let decay_t = (t - attack) / (note_duration - attack).max(0.001);
                (1.0 - decay_t).max(0.0)
            };
            let sample = (2.0 * std::f32::consts::PI * freq * t).sin() * peak_gain * env;
            let v = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
            // stereo intercalado
            out.push(v);
            out.push(v);
        }
    }
    out
}

fn run_render_loop(mixer: Arc<AudioPlaybackMixer>) -> Result<(), Box<dyn std::error::Error>> {
    let _ = initialize_mta();

    let format = WaveFormat::new(
        32,
        32,
        &SampleType::Float,
        SAMPLE_RATE as usize,
        CHANNELS as usize,
        None,
    );

    let enumerator = DeviceEnumerator::new()?;
    let device = enumerator.get_default_device(&Direction::Render)?;
    let mut client = device.get_iaudioclient()?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: 200_000,
    };
    // direction (endpoint) is Render, stream direction is Render
    client.initialize_client(&format, &Direction::Render, &mode)?;

    let event = client.set_get_eventhandle()?;
    let render = client.get_audiorenderclient()?;
    let buffer_frames = client.get_buffer_size()? as usize;
    client.start_stream()?;

    let mut pending: VecDeque<u8> = VecDeque::new();
    let bytes_per_frame = (CHANNELS as usize) * 4; // f32 stereo

    while !mixer.is_stopped() && Arc::strong_count(&mixer) > 1 {
        let available = client.get_available_space_in_frames()? as usize;
        let frames_to_write = available.min(buffer_frames);
        if frames_to_write > 0 {
            let mixed = mixer.take_mixed_chunk(frames_to_write);
            // convert i16 interleaved -> f32 interleaved bytes
            for sample in mixed {
                let f = (sample as f32) / 32767.0;
                pending.extend(f.to_le_bytes());
            }
            // pad with silence if somehow short
            let needed_bytes = frames_to_write * bytes_per_frame;
            while pending.len() < needed_bytes {
                pending.extend(0.0f32.to_le_bytes());
            }

            let mut chunk = Vec::with_capacity(needed_bytes);
            for _ in 0..needed_bytes {
                chunk.push(pending.pop_front().unwrap_or(0));
            }
            render.write_to_device(frames_to_write, &chunk, None)?;
        }

        let _ = event.wait_for_event(100);
    }

    // drain silently on stop
    client.stop_stream().ok();
    Ok(())
}
