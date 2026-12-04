//! Direct WASAPI microphone capture fallback for drivers (like Intel Smart Sound)
//! that reject cpal's shared stream configuration.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::thread::JoinHandle;
use std::time::Duration;

use color_eyre::eyre::{Result, eyre};
use cpal::Device;
use cpal::traits::DeviceTrait;
use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    ActivateAudioInterfaceAsync, DEVINTERFACE_AUDIO_CAPTURE, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioClient3, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    StringFromIID,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{HRESULT, HSTRING, IUnknown, Interface, PCWSTR, Ref, implement};

use super::mix_format::{MixFormat, float_format_bytes};

const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(3);
const POLLING_BUFFER_HNS: i64 = 10_000_000;
const PERIODICITY_HNS: i64 = 0;
const CONVERTED_SAMPLE_RATE: u32 = 16_000;
const SPEAKER_FRONT_CENTER: u32 = 0x4;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const EVENT_WAIT_MS: u32 = 100;

pub struct WasapiCapture {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Path {
    Event,
    Polling,
    SharedAudioStream,
    InterfaceActivation,
    DefaultInterfaceActivation,
    AutoConvert,
}

const PATHS: [Path; 6] = [
    Path::Event,
    Path::Polling,
    Path::SharedAudioStream,
    Path::InterfaceActivation,
    Path::DefaultInterfaceActivation,
    Path::AutoConvert,
];

impl Path {
    fn flags(self) -> u32 {
        match self {
            Self::Polling => 0,
            Self::AutoConvert => {
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
            }
            _ => AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        }
    }

    fn buffer_hns(self) -> i64 {
        match self {
            Self::Polling => POLLING_BUFFER_HNS,
            _ => 0,
        }
    }

    fn polls(self) -> bool {
        self == Self::Polling
    }
}

pub struct StartedWasapi {
    pub capture: WasapiCapture,
    pub chunks: mpsc::Receiver<Vec<f32>>,
    pub errors: mpsc::Receiver<String>,
    pub sample_rate: u32,
}

pub fn start(device: &Device) -> Result<StartedWasapi> {
    let id = device
        .id()
        .map_err(|e| eyre!("could not read microphone id: {e}"))?
        .id()
        .to_owned();
    let (sender, chunks) = mpsc::channel();
    let (error_sender, errors) = mpsc::sync_channel(1);
    let (ready_sender, ready) = mpsc::sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker = std::thread::Builder::new()
        .name("wasapi-capture".into())
        .spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            run(&id, &worker_stop, &ready_sender, &sender, &error_sender);
        })
        .map_err(|e| eyre!("could not start wasapi thread: {e}"))?;
    let sample_rate = match ready.recv_timeout(OPEN_TIMEOUT) {
        Ok(Ok(rate)) => rate,
        Ok(Err(error)) => {
            let _ = worker.join();
            return Err(eyre!(error));
        }
        Err(_) => {
            stop.store(true, Ordering::Release);
            return Err(eyre!("microphone did not open through WASAPI in time"));
        }
    };
    Ok(StartedWasapi {
        capture: WasapiCapture {
            stop,
            worker: Some(worker),
        },
        chunks,
        errors,
        sample_rate,
    })
}

struct Opened {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: MixFormat,
    event: Option<OwnedEvent>,
}

struct OwnedEvent(HANDLE);

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn run(
    id: &str,
    stop: &AtomicBool,
    ready: &SyncSender<std::result::Result<u32, String>>,
    chunks: &Sender<Vec<f32>>,
    errors: &SyncSender<String>,
) {
    let opened = match open(id) {
        Ok(opened) => opened,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if ready.send(Ok(opened.format.sample_rate)).is_err() {
        let _ = unsafe { opened.client.Stop() };
        return;
    }
    if let Err(error) = capture_loop(&opened, stop, chunks) {
        let _ = errors.try_send(error);
    }
    let _ = unsafe { opened.client.Stop() };
}

fn open(id: &str) -> std::result::Result<Opened, String> {
    let device = endpoint(id).map_err(|e| format!("could not find microphone: {}", hresult(&e)))?;
    let is_default = super::default_endpoint::default_capture_id().is_some_and(|d| d == id);
    let mut failures = Vec::new();
    for path in PATHS {
        if path == Path::DefaultInterfaceActivation && !is_default {
            continue;
        }
        match open_with(&device, id, path) {
            Ok(opened) => return Ok(opened),
            Err(error) => failures.push(format!("{path:?}: {error}")),
        }
    }
    Err(format!(
        "could not open microphone via WASAPI: {}",
        failures.join("; ")
    ))
}

fn open_with(device: &IMMDevice, id: &str, path: Path) -> std::result::Result<Opened, String> {
    let fail = |step: &str, err: windows::core::Error| format!("{step}: {}", hresult(&err));
    let client: IAudioClient = match path {
        Path::InterfaceActivation | Path::DefaultInterfaceActivation => {
            let iface = match path {
                Path::InterfaceActivation => endpoint_interface_path(id),
                _ => default_capture_interface().map_err(|e| fail("StringFromIID", e))?,
            };
            activate_interface(&iface).map_err(|e| fail("ActivateAudioInterfaceAsync", e))?
        }
        _ => unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| fail("Activate", e))?,
    };
    let mix = MixFormatPtr(unsafe { client.GetMixFormat() }.map_err(|e| fail("GetMixFormat", e))?);
    let mix_format = mix
        .read()
        .ok_or_else(|| "GetMixFormat returned unreadable format".to_string())?;
    let converted = (path == Path::AutoConvert)
        .then(|| float_format_bytes(1, CONVERTED_SAMPLE_RATE, SPEAKER_FRONT_CENTER));
    let (format_ptr, format) = match &converted {
        Some(bytes) => (
            bytes.as_ptr().cast::<WAVEFORMATEX>(),
            MixFormat::parse(bytes).ok_or_else(|| "requested format unreadable".to_string())?,
        ),
        None => (mix.0.cast_const(), mix_format),
    };
    if !format.is_decodable() {
        return Err(format!("unsupported format ({format})"));
    }
    if path == Path::SharedAudioStream {
        let client3: IAudioClient3 = client
            .cast()
            .map_err(|e| fail("QueryInterface(IAudioClient3)", e))?;
        let (mut default, mut fundamental, mut minimum, mut maximum) = (0, 0, 0, 0);
        unsafe {
            client3.GetSharedModeEnginePeriod(
                format_ptr,
                &mut default,
                &mut fundamental,
                &mut minimum,
                &mut maximum,
            )
        }
        .map_err(|e| fail("GetSharedModeEnginePeriod", e))?;
        unsafe { client3.InitializeSharedAudioStream(path.flags(), default, format_ptr, None) }
            .map_err(|e| fail("InitializeSharedAudioStream", e))?;
    } else {
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                path.flags(),
                path.buffer_hns(),
                PERIODICITY_HNS,
                format_ptr,
                None,
            )
        }
        .map_err(|e| fail("Initialize", e))?;
    }
    let event = if path.polls() {
        None
    } else {
        let event = OwnedEvent(
            unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
                .map_err(|e| fail("CreateEvent", e))?,
        );
        unsafe { client.SetEventHandle(event.0) }.map_err(|e| fail("SetEventHandle", e))?;
        Some(event)
    };
    let capture: IAudioCaptureClient =
        unsafe { client.GetService() }.map_err(|e| fail("GetService", e))?;
    unsafe { client.Start() }.map_err(|e| fail("Start", e))?;
    Ok(Opened {
        client,
        capture,
        format,
        event,
    })
}

fn endpoint(id: &str) -> windows::core::Result<IMMDevice> {
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let id = HSTRING::from(id);
    unsafe { enumerator.GetDevice(PCWSTR(id.as_ptr())) }
}

fn endpoint_interface_path(id: &str) -> String {
    format!(r"\\?\SWD#MMDEVAPI#{id}#{{{DEVINTERFACE_AUDIO_CAPTURE:?}}}").to_lowercase()
}

fn default_capture_interface() -> windows::core::Result<String> {
    let text = unsafe { StringFromIID(&DEVINTERFACE_AUDIO_CAPTURE)? };
    let path = unsafe { text.to_string() }.map_err(|_| windows::core::Error::from(E_FAIL));
    unsafe { CoTaskMemFree(Some(text.as_ptr().cast_const().cast())) };
    path
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct ActivationDone(mpsc::Sender<windows::core::Result<IAudioClient>>);

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationDone_Impl {
    fn ActivateCompleted(
        &self,
        operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let result = operation.ok().and_then(|op| {
            let mut status = HRESULT::default();
            let mut interface: Option<IUnknown> = None;
            unsafe { op.GetActivateResult(&mut status, &mut interface)? };
            status.ok()?;
            interface
                .ok_or_else(|| windows::core::Error::from(E_FAIL))?
                .cast::<IAudioClient>()
        });
        let _ = self.0.send(result);
        Ok(())
    }
}

fn activate_interface(interface_path: &str) -> windows::core::Result<IAudioClient> {
    let (sender, done) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = ActivationDone(sender).into();
    let interface_path = HSTRING::from(interface_path);
    unsafe {
        ActivateAudioInterfaceAsync(
            PCWSTR(interface_path.as_ptr()),
            &IAudioClient::IID,
            None,
            &handler,
        )?
    };
    done.recv_timeout(ACTIVATION_TIMEOUT)
        .map_err(|_| windows::core::Error::new(E_FAIL, "activation timed out"))?
}

struct MixFormatPtr(*mut WAVEFORMATEX);

impl MixFormatPtr {
    fn bytes(&self) -> Option<&[u8]> {
        if self.0.is_null() {
            return None;
        }
        Some(unsafe {
            let extra = usize::from(std::ptr::addr_of!((*self.0).cbSize).read_unaligned());
            std::slice::from_raw_parts(
                self.0.cast::<u8>(),
                std::mem::size_of::<WAVEFORMATEX>() + extra,
            )
        })
    }

    fn read(&self) -> Option<MixFormat> {
        MixFormat::parse(self.bytes()?)
    }
}

impl Drop for MixFormatPtr {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast_const().cast())) };
    }
}

fn capture_loop(
    opened: &Opened,
    stop: &AtomicBool,
    chunks: &Sender<Vec<f32>>,
) -> std::result::Result<(), String> {
    let block = usize::from(opened.format.block_align);
    while !stop.load(Ordering::Acquire) {
        match &opened.event {
            Some(event) => {
                unsafe { WaitForSingleObject(event.0, EVENT_WAIT_MS) };
            }
            None => std::thread::sleep(POLL_INTERVAL),
        }
        loop {
            let packet = unsafe { opened.capture.GetNextPacketSize() }
                .map_err(|e| format!("microphone stream failed: {}", hresult(&e)))?;
            if packet == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe {
                opened
                    .capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
            }
            .map_err(|e| format!("microphone stream failed: {}", hresult(&e)))?;
            let frame_count = frames as usize;
            let samples = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                vec![0.0; frame_count]
            } else {
                let bytes = unsafe { std::slice::from_raw_parts(data, frame_count * block) };
                opened.format.decode_mono(bytes)
            };
            unsafe { opened.capture.ReleaseBuffer(frames) }
                .map_err(|e| format!("microphone stream failed: {}", hresult(&e)))?;
            if !samples.is_empty() && chunks.send(samples).is_err() {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn hresult(error: &windows::core::Error) -> String {
    format!("{} ({:#010x})", error.message(), error.code().0 as u32)
}
