//! Records from a microphone with WASAPI, in shared mode, whatever format the device runs in.

use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use voice_core::audio::level::LevelMeter;
use voice_core::audio::resample::{OUTPUT_RATE, Resampler};
use voice_core::session::{Event, MicrophoneProblem, SessionId};
use voice_core::speech::worker::Recording;
use voice_core::ui::settings::Input;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{E_ACCESSDENIED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    DEVICE_STATE_ACTIVE, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    WAVE_FORMAT_PCM, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture, eConsole,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, WaitForMultipleObjects,
};
use windows::core::{Error, HRESULT, HSTRING, Result, w};

use crate::system;
use crate::win::{Com, Signal};

/// How often a microphone that fails while recording is opened again.
const REOPEN_ATTEMPTS: u32 = 3;
/// Bluetooth headsets need seconds to switch on their microphone…
const FIRST_AUDIO_WITHIN: Duration = Duration::from_secs(5);
/// …but once running, a pause this long means that the driver is stuck.
const NEXT_AUDIO_WITHIN: Duration = Duration::from_millis(2500);

/// What Windows answers when there is no microphone at all.
const E_NOTFOUND: HRESULT = HRESULT(0x8007_0490_u32 as i32);

/// A recording in progress.
pub struct Capture {
    shared: Arc<Shared>,
}

struct Shared {
    stop: Signal,
    keep: AtomicBool,
}

impl Capture {
    /// Starts recording into `recording`. `input` is the chosen microphone; if it isn't there, the Windows
    /// default takes its place for this recording. `level` gets the loudness as `f32` bits.
    pub fn start(
        session: SessionId,
        input: Option<String>,
        recording: Recording,
        level: Arc<AtomicU32>,
        report: impl Fn(Event) + Send + 'static,
    ) -> std::result::Result<Self, MicrophoneProblem> {
        let failed = |e: String| MicrophoneProblem::Failed(e);
        let stop = Signal::new().map_err(|e| failed(e.message()))?;
        let shared = Arc::new(Shared { stop, keep: AtomicBool::new(false) });
        let theirs = shared.clone();
        thread::Builder::new()
            .name("microphone".into())
            .spawn(move || run(session, input.as_deref(), &recording, &level, &theirs, &report))
            .map_err(|e| failed(e.to_string()))?;
        Ok(Self { shared })
    }

    /// Ends the recording. With `keep`, `Event::Recorded` follows once everything is in the buffer.
    pub fn stop(self, keep: bool) {
        self.shared.keep.store(keep, Ordering::SeqCst);
    }
}

/// However a recording is let go of, its microphone is closed.
impl Drop for Capture {
    fn drop(&mut self) {
        self.shared.stop.set();
    }
}

fn run(
    session: SessionId,
    input: Option<&str>,
    recording: &Recording,
    level: &AtomicU32,
    shared: &Shared,
    report: &dyn Fn(Event),
) {
    let _com = Com::start(COINIT_MULTITHREADED);
    let mut task = 0u32;
    // SAFETY: only raises the priority of this thread; reverted below.
    let boost = unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut task) };

    let mut failures = 0;
    let mut has_opened = false;
    let stopped = loop {
        let mut opened = || {
            if !std::mem::replace(&mut has_opened, true) {
                report(Event::MicrophoneOpened(session));
            }
        };
        match Stream::open(input).and_then(|mut s| s.record(recording, level, shared, &mut opened)) {
            Ok(()) => break true,
            Err(problem) if !has_opened => {
                // Try a second time before telling the user.
                let is_final = !matches!(problem, Problem::Failed(_)) || failures >= 1;
                if is_final {
                    report(Event::MicrophoneFailed(session, problem.into()));
                    break false;
                }
                failures += 1;
            }
            Err(_) if failures < REOPEN_ATTEMPTS => {
                // Unplugged, or its format was changed: go on with whatever is there now.
                failures += 1;
                thread::sleep(Duration::from_millis(150));
            }
            Err(_) => {
                report(Event::MicrophoneLost(session));
                // SAFETY: waits for a handle that is open as long as `shared`.
                unsafe { WaitForMultipleObjects(&[shared.stop.handle()], false, 10_000) };
                break true;
            }
        }
    };
    level.store(0, Ordering::Relaxed);
    if let Ok(boost) = boost {
        // SAFETY: undoes the call above on the same thread.
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(boost);
        }
    }
    if stopped && shared.keep.load(Ordering::SeqCst) {
        let samples = recording.lock().unwrap().len();
        report(Event::Recorded(session, samples as f64 / f64::from(OUTPUT_RATE)));
    }
}

enum Problem {
    Blocked,
    Missing,
    Failed(Error),
}

impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        match e.code() {
            E_ACCESSDENIED => Self::Blocked,
            E_NOTFOUND => Self::Missing,
            _ => Self::Failed(e),
        }
    }
}

impl From<Problem> for MicrophoneProblem {
    fn from(p: Problem) -> Self {
        match p {
            Problem::Blocked => Self::Blocked,
            // With access turned off for the whole computer, some systems hide the microphones instead.
            Problem::Missing | Problem::Failed(_) if system::is_microphone_blocked() => Self::Blocked,
            Problem::Missing => Self::Missing,
            Problem::Failed(e) if e.code() == AUDCLNT_E_DEVICE_IN_USE => {
                Self::Failed("Another app is using the microphone".into())
            }
            Problem::Failed(_) => Self::Failed("The microphone didn't start".into()),
        }
    }
}

#[derive(Clone, Copy)]
enum SampleFormat {
    Float32,
    Pcm16,
    Pcm24,
    Pcm32,
}

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    ready: Signal,
    format: SampleFormat,
    channels: usize,
    /// Bytes per frame.
    stride: usize,
    resampler: Resampler,
    meter: LevelMeter,
    mono: Vec<f32>,
    converted: Vec<f32>,
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: COM is running on this thread.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// The chosen microphone if it is connected, otherwise the Windows default.
fn device(input: Option<&str>) -> Result<IMMDevice> {
    let enumerator = enumerator()?;
    // SAFETY: the string outlives the calls.
    unsafe {
        if let Some(id) = input
            && let Ok(device) = enumerator.GetDevice(&HSTRING::from(id))
            && device.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE)
        {
            return Ok(device);
        }
        enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)
    }
}

impl Stream {
    fn open(input: Option<&str>) -> std::result::Result<Self, Problem> {
        // SAFETY: the format block is read before it is freed; COM objects manage their own lifetime.
        unsafe {
            let client: IAudioClient = device(input)?.Activate(CLSCTX_ALL, None)?;
            let mix = client.GetMixFormat()?;
            let (format, channels, rate, stride) = describe(mix);
            const BUFFER: i64 = 2_000_000; // 200 ms in units of 100 ns: survives a busy computer
            let result =
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, BUFFER, 0, mix, None);
            CoTaskMemFree(Some(mix.cast()));
            result?;
            let Some(format) = format else {
                return Err(Problem::Failed(Error::from_hresult(E_NOTFOUND)));
            };
            let ready = Signal::new()?;
            client.SetEventHandle(ready.handle())?;
            let capture = client.GetService()?;
            Ok(Self {
                client,
                capture,
                ready,
                format,
                channels,
                stride,
                resampler: Resampler::new(rate),
                meter: LevelMeter::default(),
                mono: Vec::new(),
                converted: Vec::new(),
            })
        }
    }

    /// Runs until the stop signal.
    fn record(
        &mut self,
        recording: &Recording,
        level: &AtomicU32,
        shared: &Shared,
        opened: &mut dyn FnMut(),
    ) -> std::result::Result<(), Problem> {
        // SAFETY: the client was initialised in `open`.
        unsafe { self.client.Start()? };
        opened();
        let handles = [shared.stop.handle(), self.ready.handle()];
        let mut last_audio = Instant::now();
        let mut patience = FIRST_AUDIO_WITHIN;
        let result = loop {
            // SAFETY: both handles are open during the wait.
            let signal = unsafe { WaitForMultipleObjects(&handles, false, 250) };
            if signal == WAIT_OBJECT_0 {
                // What the device has already heard belongs to the recording. If it fails right now, that is all
                // there is: the signal is used up, so a microphone opened again would never be stopped.
                if shared.keep.load(Ordering::SeqCst) {
                    let _ = self.read(recording, level);
                }
                break Ok(());
            }
            match self.read(recording, level) {
                Ok(0) if signal == WAIT_TIMEOUT && last_audio.elapsed() > patience => {
                    break Err(Error::from_hresult(E_NOTFOUND));
                }
                Ok(0) => {}
                Ok(_) => (last_audio, patience) = (Instant::now(), NEXT_AUDIO_WITHIN),
                Err(e) => break Err(e),
            }
        };
        self.converted.clear();
        self.resampler.flush(&mut self.converted);
        recording.lock().unwrap().extend_from_slice(&self.converted);
        // SAFETY: stopping a stream that has failed is allowed.
        unsafe {
            let _ = self.client.Stop();
        }
        // Whatever goes wrong now, the microphone itself was allowed and present.
        result.map_err(Problem::Failed)
    }

    /// Moves everything the device has delivered into the recording. Returns the number of frames.
    fn read(&mut self, recording: &Recording, level: &AtomicU32) -> Result<usize> {
        let mut total = 0;
        self.converted.clear();
        // SAFETY: WASAPI guarantees `frames * stride` readable bytes until the buffer is released.
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (ptr::null_mut(), 0u32, 0u32);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let count = frames as usize;
                self.mono.clear();
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    self.mono.resize(count, 0.0);
                } else {
                    let bytes = std::slice::from_raw_parts(data, count * self.stride);
                    mix_down(bytes, self.format, self.channels, self.stride, &mut self.mono);
                }
                self.capture.ReleaseBuffer(frames)?;
                self.resampler.push(&self.mono, &mut self.converted);
                total += count;
            }
        }
        if !self.converted.is_empty() {
            level.store(self.meter.push(&self.converted).to_bits(), Ordering::Relaxed);
            recording.lock().unwrap().extend_from_slice(&self.converted);
        }
        Ok(total)
    }
}

/// Sample format, channels, rate and bytes per frame. The structures are packed, so fields are copied out.
unsafe fn describe(mix: *const WAVEFORMATEX) -> (Option<SampleFormat>, usize, u32, usize) {
    // SAFETY: Windows returned a complete format; the tag tells whether the longer structure follows.
    unsafe {
        let basic = *mix;
        let (mut tag, bits) = (u32::from(basic.wFormatTag), basic.wBitsPerSample);
        if tag == WAVE_FORMAT_EXTENSIBLE {
            let sub_format = (*mix.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat;
            tag = match sub_format {
                KSDATAFORMAT_SUBTYPE_IEEE_FLOAT => WAVE_FORMAT_IEEE_FLOAT,
                KSDATAFORMAT_SUBTYPE_PCM => WAVE_FORMAT_PCM,
                _ => 0,
            };
        }
        let format = match (tag, bits) {
            (WAVE_FORMAT_IEEE_FLOAT, 32) => Some(SampleFormat::Float32),
            (WAVE_FORMAT_PCM, 16) => Some(SampleFormat::Pcm16),
            (WAVE_FORMAT_PCM, 24) => Some(SampleFormat::Pcm24),
            (WAVE_FORMAT_PCM, 32) => Some(SampleFormat::Pcm32),
            _ => None,
        };
        (format, usize::from(basic.nChannels).max(1), basic.nSamplesPerSec, usize::from(basic.nBlockAlign).max(1))
    }
}

fn mix_down(bytes: &[u8], format: SampleFormat, channels: usize, stride: usize, mono: &mut Vec<f32>) {
    let size = stride / channels;
    let sample = |b: &[u8]| match format {
        SampleFormat::Float32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        SampleFormat::Pcm16 => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
        SampleFormat::Pcm24 => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0,
        SampleFormat::Pcm32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
    };
    mono.extend(bytes.chunks_exact(stride).map(|frame| {
        frame.chunks_exact(size).map(sample).sum::<f32>() / channels as f32
    }));
}

/// The connected microphones, and the name of the Windows default.
pub fn inputs() -> (Vec<Input>, Option<String>) {
    let list = || -> Result<(Vec<Input>, Option<String>)> {
        // SAFETY: COM is running on every thread that calls this.
        unsafe {
            let enumerator = enumerator()?;
            let devices = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            let mut inputs = Vec::new();
            for i in 0..devices.GetCount()? {
                if let Ok(input) = devices.Item(i).and_then(|d| describe_device(&d)) {
                    inputs.push(input);
                }
            }
            let default = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole).and_then(|d| describe_device(&d));
            Ok((inputs, default.ok().map(|d| d.name)))
        }
    };
    list().unwrap_or_default()
}

fn describe_device(device: &IMMDevice) -> Result<Input> {
    // SAFETY: the id is copied and then freed as documented.
    unsafe {
        let raw = device.GetId()?;
        let id = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0.cast()));
        let name = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
        Ok(Input { id, name: if name.is_empty() { "Microphone".into() } else { name } })
    }
}

/// Reads and discards a moment of audio, for the self-test. Returns the number of samples.
pub fn probe(time: Duration) -> std::result::Result<usize, String> {
    let recording = Recording::default();
    let (tell, told) = std::sync::mpsc::channel();
    let report = move |event| drop(tell.send(event));
    let capture = Capture::start(1, None, recording.clone(), Arc::default(), report).map_err(|p| format!("{p:?}"))?;
    match told.recv_timeout(Duration::from_secs(10)) {
        Ok(Event::MicrophoneOpened(_)) => {}
        other => return Err(format!("{other:?}")),
    }
    thread::sleep(time);
    capture.stop(true);
    let _ = told.recv_timeout(Duration::from_secs(5));
    let samples = recording.lock().unwrap().len();
    Ok(samples)
}
