//! A desktop [`AudioSink`] for Windows, written directly against WASAPI (shared mode) with no
//! dependencies: COM vtables are called through raw pointers and `ole32` is linked through the
//! import library that ships with every Rust Windows toolchain. Used by development builds and the
//! `play` example; enabled by the `desktop` feature on Windows (never compiled for Android).
//!
//! The stream is opened in exactly the engine's format (32-bit float, its sample rate and channel
//! count) with `AUTOCONVERTPCM`, so Windows' audio engine does any resampling/remixing. A render
//! thread moves audio from a ring buffer into the WASAPI buffer, and the played position comes
//! from `IAudioClock`, so it accounts for the device latency.
//!
//! (cpal was evaluated first, but its `windows` dependencies link with `raw-dylib`, which needs
//! binutils' `dlltool` + `as` on the windows-gnu toolchain.)

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use super::sink::{AudioSink, SinkError, SinkFormat};

/// Ring buffer between the engine and the render thread.
const RING_MS: u64 = 100;
/// The WASAPI buffer duration (100 ns units): 100 ms.
const DEVICE_BUFFER_HNS: i64 = 1_000_000;
/// Render thread polling interval.
const POLL: Duration = Duration::from_millis(4);

mod ffi {
    #![allow(non_snake_case, clippy::upper_case_acronyms)]
    use std::ffi::c_void;

    pub type HRESULT = i32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct GUID {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    pub const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
        GUID { data1: d1, data2: d2, data3: d3, data4: d4 }
    }

    pub const CLSID_MM_DEVICE_ENUMERATOR: GUID =
        guid(0xBCDE0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
    pub const IID_IMM_DEVICE_ENUMERATOR: GUID =
        guid(0xA95664D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
    pub const IID_IAUDIO_CLIENT: GUID =
        guid(0x1CB9AD4C, 0xDBFA, 0x4C32, [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2]);
    pub const IID_IAUDIO_RENDER_CLIENT: GUID =
        guid(0xF294ACFC, 0x3146, 0x4483, [0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2]);
    pub const IID_IAUDIO_CLOCK: GUID =
        guid(0xCD63314F, 0x3FBA, 0x4A1B, [0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7]);
    pub const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
        guid(0x00000003, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);

    pub const COINIT_MULTITHREADED: u32 = 0;
    pub const CLSCTX_ALL: u32 = 0x17;
    pub const E_RENDER: u32 = 0;
    pub const E_CONSOLE: u32 = 0;
    pub const DEVICE_STATE_ACTIVE: u32 = 1;
    pub const AUDCLNT_SHAREMODE_SHARED: u32 = 0;
    pub const AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM: u32 = 0x8000_0000;
    pub const AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY: u32 = 0x0800_0000;
    pub const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

    #[repr(C, packed(1))]
    pub struct WAVEFORMATEXTENSIBLE {
        pub wFormatTag: u16,
        pub nChannels: u16,
        pub nSamplesPerSec: u32,
        pub nAvgBytesPerSec: u32,
        pub nBlockAlign: u16,
        pub wBitsPerSample: u16,
        pub cbSize: u16,
        pub wValidBitsPerSample: u16,
        pub dwChannelMask: u32,
        pub SubFormat: GUID,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        pub fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> HRESULT;
        pub fn CoUninitialize();
        pub fn CoCreateInstance(
            clsid: *const GUID,
            outer: *mut c_void,
            clsctx: u32,
            iid: *const GUID,
            out: *mut *mut c_void,
        ) -> HRESULT;
    }
}

use ffi::*;

/// An owned COM interface pointer.
struct Com(*mut c_void);

impl Com {
    /// The function at vtable slot `index`.
    unsafe fn method<F: Copy>(&self, index: usize) -> F {
        unsafe {
            let vtable = *(self.0 as *const *const *const c_void);
            let f = *vtable.add(index);
            std::mem::transmute_copy::<*const c_void, F>(&f)
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let release: unsafe extern "system" fn(*mut c_void) -> u32 = self.method(2);
                release(self.0);
            }
        }
    }
}

fn check(hr: HRESULT, what: &str) -> Result<(), String> {
    if hr < 0 { Err(format!("{what} failed: HRESULT 0x{:08X}", hr as u32)) } else { Ok(()) }
}

/// An initialized shared-mode render stream.
struct Stream {
    client: Com,
    render: Com,
    clock: Com,
    buffer_frames: u32,
    clock_frequency: u64,
    sample_rate: u32,
    channels: usize,
}

/// The default render endpoint (`IMMDevice`).
fn default_device(enumerator: &Com) -> Result<Com, String> {
    unsafe {
        type GetDefault = unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT;
        let mut device = null_mut();
        let get_default: GetDefault = enumerator.method(4);
        check(get_default(enumerator.0, E_RENDER, E_CONSOLE, &mut device), "GetDefaultAudioEndpoint")
            .map_err(|e| {
                format!("no default audio output device ({e}; {} active render endpoints)", active_endpoints(enumerator))
            })?;
        Ok(Com(device))
    }
}

/// The number of active render endpoints (diagnostics).
fn active_endpoints(enumerator: &Com) -> String {
    unsafe {
        type Enum = unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT;
        let enum_endpoints: Enum = enumerator.method(3);
        let mut collection = null_mut();
        if enum_endpoints(enumerator.0, E_RENDER, DEVICE_STATE_ACTIVE, &mut collection) < 0 {
            return "unknown".into();
        }
        let collection = Com(collection);
        let get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT = collection.method(3);
        let mut count = 0;
        if get_count(collection.0, &mut count) < 0 {
            return "unknown".into();
        }
        count.to_string()
    }
}

impl Stream {
    fn open(enumerator: &Com, format: SinkFormat) -> Result<Stream, String> {
        unsafe {
            let device = default_device(enumerator)?;

            type Activate =
                unsafe extern "system" fn(*mut c_void, *const GUID, u32, *mut c_void, *mut *mut c_void) -> HRESULT;
            let mut client = null_mut();
            let activate: Activate = device.method(3);
            check(activate(device.0, &IID_IAUDIO_CLIENT, CLSCTX_ALL, null_mut(), &mut client), "Activate")?;
            let client = Com(client);

            let channels = format.channels.max(1);
            let block_align = channels * 4;
            let wfx = WAVEFORMATEXTENSIBLE {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE,
                nChannels: channels,
                nSamplesPerSec: format.sample_rate,
                nAvgBytesPerSec: format.sample_rate * block_align as u32,
                nBlockAlign: block_align,
                wBitsPerSample: 32,
                cbSize: 22,
                wValidBitsPerSample: 32,
                dwChannelMask: channel_mask(channels),
                SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
            };
            type Initialize = unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                i64,
                i64,
                *const WAVEFORMATEXTENSIBLE,
                *const GUID,
            ) -> HRESULT;
            let initialize: Initialize = client.method(3);
            check(
                initialize(
                    client.0,
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    DEVICE_BUFFER_HNS,
                    0,
                    &wfx,
                    std::ptr::null(),
                ),
                "IAudioClient::Initialize",
            )?;

            type GetU32 = unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT;
            let mut buffer_frames = 0;
            let get_buffer_size: GetU32 = client.method(4);
            check(get_buffer_size(client.0, &mut buffer_frames), "GetBufferSize")?;

            type GetService = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
            let get_service: GetService = client.method(14);
            let mut render = null_mut();
            check(get_service(client.0, &IID_IAUDIO_RENDER_CLIENT, &mut render), "GetService(render)")?;
            let render = Com(render);
            let mut clock = null_mut();
            check(get_service(client.0, &IID_IAUDIO_CLOCK, &mut clock), "GetService(clock)")?;
            let clock = Com(clock);

            type GetU64 = unsafe extern "system" fn(*mut c_void, *mut u64) -> HRESULT;
            let mut clock_frequency = 0;
            let get_frequency: GetU64 = clock.method(3);
            check(get_frequency(clock.0, &mut clock_frequency), "IAudioClock::GetFrequency")?;

            Ok(Stream {
                client,
                render,
                clock,
                buffer_frames,
                clock_frequency: clock_frequency.max(1),
                sample_rate: format.sample_rate,
                channels: channels as usize,
            })
        }
    }

    fn call0(&self, index: usize, what: &str) -> Result<(), String> {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void) -> HRESULT = self.client.method(index);
            check(f(self.client.0), what)
        }
    }

    fn start(&self) -> Result<(), String> {
        self.call0(10, "IAudioClient::Start")
    }

    fn stop(&self) -> Result<(), String> {
        self.call0(11, "IAudioClient::Stop")
    }

    fn reset(&self) -> Result<(), String> {
        self.call0(12, "IAudioClient::Reset")
    }

    fn padding(&self) -> Result<u32, String> {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT = self.client.method(6);
            let mut padding = 0;
            check(f(self.client.0, &mut padding), "GetCurrentPadding")?;
            Ok(padding)
        }
    }

    /// Frames played by the device since the last reset.
    fn position_frames(&self) -> Result<u64, String> {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *mut u64, *mut u64) -> HRESULT = self.clock.method(4);
            let mut position = 0;
            check(f(self.clock.0, &mut position, null_mut()), "IAudioClock::GetPosition")?;
            Ok((position as u128 * self.sample_rate as u128 / self.clock_frequency as u128) as u64)
        }
    }

    /// Copy `samples` (whole frames) into the device buffer.
    fn submit(&self, samples: impl Iterator<Item = f32>, frames: u32) -> Result<(), String> {
        unsafe {
            let get: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u8) -> HRESULT = self.render.method(3);
            let release: unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT = self.render.method(4);
            let mut data = null_mut();
            check(get(self.render.0, frames, &mut data), "IAudioRenderClient::GetBuffer")?;
            let out = std::slice::from_raw_parts_mut(data as *mut f32, frames as usize * self.channels);
            for (o, s) in out.iter_mut().zip(samples) {
                *o = s;
            }
            check(release(self.render.0, frames, 0), "IAudioRenderClient::ReleaseBuffer")
        }
    }
}

fn channel_mask(channels: u16) -> u32 {
    match channels {
        1 => 0x4,              // front center
        2 => 0x3,              // front left/right
        3 => 0x7,              // + center
        4 => 0x33,             // quad
        5 => 0x37,             // 5.0
        6 => 0x3F,             // 5.1
        7 => 0x13F,            // 6.1
        8 => 0x63F,            // 7.1
        _ => 0,
    }
}

#[derive(Default)]
struct State {
    buf: VecDeque<f32>,
    capacity_samples: usize,
    channels: usize,
    /// Whether the engine wants output running.
    playing: bool,
    /// Whether the device stream is started.
    running: bool,
    reset_pending: bool,
    /// Frames handed to the device since the last reset.
    submitted: u64,
    /// Frames played by the device since the last reset (monotonic, ≤ submitted).
    played: u64,
    configure: Option<(SinkFormat, Sender<Result<(), String>>)>,
    shutdown: bool,
    error: Option<String>,
}

struct Shared {
    state: Mutex<State>,
    cond: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// An output sink on the default Windows audio endpoint (WASAPI shared mode).
pub struct DesktopSink {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    format: Option<SinkFormat>,
    /// Frames accepted since the last configure/flush.
    written: u64,
}

impl DesktopSink {
    /// Start the render thread and connect to the audio system.
    pub fn new() -> Result<Self, SinkError> {
        let shared = Arc::new(Shared { state: Mutex::new(State::default()), cond: Condvar::new() });
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("coverture-wasapi".into())
            .spawn(move || render_thread(thread_shared, ready_tx))
            .map_err(|e| SinkError(e.to_string()))?;
        ready_rx
            .recv()
            .map_err(|_| SinkError("audio thread failed to start".into()))?
            .map_err(SinkError)?;
        Ok(Self { shared, thread: Some(thread), format: None, written: 0 })
    }
}

fn render_thread(shared: Arc<Shared>, ready: Sender<Result<(), String>>) {
    unsafe {
        let hr = CoInitializeEx(null_mut(), COINIT_MULTITHREADED);
        if hr < 0 {
            let _ = ready.send(Err(format!("CoInitializeEx failed: 0x{:08X}", hr as u32)));
            return;
        }
    }
    let enumerator = unsafe {
        let mut e = null_mut();
        let hr = CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut e,
        );
        if let Err(err) = check(hr, "CoCreateInstance(MMDeviceEnumerator)") {
            let _ = ready.send(Err(err));
            CoUninitialize();
            return;
        }
        Com(e)
    };
    // Fail early (in `DesktopSink::new`) if there is no output device at all.
    if let Err(e) = default_device(&enumerator) {
        let _ = ready.send(Err(e));
        drop(enumerator);
        unsafe { CoUninitialize() };
        return;
    }
    let _ = ready.send(Ok(()));
    let mut stream: Option<Stream> = None;
    let mut state = shared.lock();
    loop {
        if state.shutdown {
            break;
        }
        if let Some((format, reply)) = state.configure.take() {
            stream = None;
            state.running = false;
            state.reset_pending = false;
            state.submitted = 0;
            state.played = 0;
            state.error = None;
            match Stream::open(&enumerator, format) {
                Ok(s) => {
                    state.channels = s.channels;
                    state.capacity_samples =
                        (format.sample_rate as u64 * RING_MS / 1000) as usize * s.channels;
                    stream = Some(s);
                    let _ = reply.send(Ok(()));
                }
                Err(e) => {
                    let _ = reply.send(Err(e));
                }
            }
        }
        if let Some(s) = &stream
            && let Err(e) = service(s, &mut state) {
                log::error!("audio output error: {e}");
                state.error = Some(e);
                state.running = false;
                stream = None;
            }
        shared.cond.notify_all();
        state = shared.cond.wait_timeout(state, POLL).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(state);
    drop(stream);
    drop(enumerator);
    unsafe { CoUninitialize() };
}

/// One render-thread iteration (with the state locked).
fn service(s: &Stream, state: &mut State) -> Result<(), String> {
    if state.reset_pending {
        if state.running {
            s.stop()?;
            state.running = false;
        }
        s.reset()?;
        state.reset_pending = false;
        state.submitted = 0;
        state.played = 0;
    }
    let padding = s.padding()?;
    // Fill the device buffer, also while paused, so that playback starts with data.
    let available = s.buffer_frames.saturating_sub(padding) as usize;
    let frames = available.min(state.buf.len() / s.channels.max(1));
    if frames > 0 {
        s.submit(state.buf.drain(..frames * s.channels), frames as u32)?;
        state.submitted += frames as u64;
    }
    if state.playing && !state.running && state.submitted > 0 {
        s.start()?;
        state.running = true;
    } else if !state.playing && state.running {
        s.stop()?;
        state.running = false;
    }
    let padding = s.padding()?;
    let position = s.position_frames()?;
    // Everything handed over and the device buffer empty: all of it was played.
    let played = if padding == 0 { state.submitted } else { position.min(state.submitted) };
    state.played = state.played.max(played);
    Ok(())
}

impl AudioSink for DesktopSink {
    fn configure(&mut self, format: SinkFormat) -> Result<(), SinkError> {
        let (tx, rx) = mpsc::channel();
        {
            let mut state = self.shared.lock();
            state.buf.clear();
            state.playing = false;
            state.configure = Some((format, tx));
        }
        self.shared.cond.notify_all();
        rx.recv().map_err(|_| SinkError("audio thread gone".into()))?.map_err(SinkError)?;
        self.format = Some(format);
        self.written = 0;
        Ok(())
    }

    fn write(&mut self, samples: &[f32]) -> Result<usize, SinkError> {
        let format = self.format.ok_or_else(|| SinkError("not configured".into()))?;
        let ch = format.channels.max(1) as usize;
        let mut state = self.shared.lock();
        if let Some(e) = &state.error {
            return Err(SinkError(e.clone()));
        }
        if state.buf.len() >= state.capacity_samples {
            state = self.shared.cond.wait_timeout(state, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
        let free_frames = state.capacity_samples.saturating_sub(state.buf.len()) / ch;
        let frames = (samples.len() / ch).min(free_frames);
        state.buf.extend(samples[..frames * ch].iter().copied());
        self.written += frames as u64;
        Ok(frames)
    }

    fn play(&mut self) {
        self.shared.lock().playing = true;
        self.shared.cond.notify_all();
    }

    fn pause(&mut self) {
        self.shared.lock().playing = false;
        self.shared.cond.notify_all();
    }

    fn flush(&mut self) {
        let mut state = self.shared.lock();
        state.buf.clear();
        state.reset_pending = true;
        state.submitted = 0;
        state.played = 0;
        self.written = 0;
        drop(state);
        self.shared.cond.notify_all();
    }

    fn played_frames(&self) -> u64 {
        let state = self.shared.lock();
        if state.reset_pending {
            return 0;
        }
        if state.buf.is_empty() && state.played >= state.submitted {
            return self.written;
        }
        state.played.min(self.written)
    }
}

impl Drop for DesktopSink {
    fn drop(&mut self) {
        self.shared.lock().shutdown = true;
        self.shared.cond.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
