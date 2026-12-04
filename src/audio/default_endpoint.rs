//! Windows default audio endpoint lookup & change notifications on a dedicated MTA COM thread.

use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, MMDeviceEnumerator, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::core::{PCWSTR, implement};

use super::{notify_input_route_changed, notify_output_route_changed};

const RESOLVE_TIMEOUT: Duration = Duration::from_millis(500);

pub fn default_input(host: &cpal::Host) -> Option<cpal::Device> {
    let id = endpoint_id(eCapture)?;
    host.input_devices()
        .ok()?
        .find(|device| listed_id(device).is_some_and(|listed| listed == id))
}

pub fn default_output(host: &cpal::Host) -> Option<cpal::Device> {
    let id = endpoint_id(eRender)?;
    host.output_devices()
        .ok()?
        .find(|device| listed_id(device).is_some_and(|listed| listed == id))
}

pub fn default_capture_id() -> Option<String> {
    endpoint_id(eCapture)
}

fn listed_id(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.id().to_owned())
}

pub fn watch() {
    let _ = requests();
}

fn endpoint_id(flow: EDataFlow) -> Option<String> {
    let requests = requests()?;
    let (reply, answer) = mpsc::sync_channel(1);
    requests.send(Request { flow, reply }).ok()?;
    answer.recv_timeout(RESOLVE_TIMEOUT).ok().flatten()
}

fn requests() -> Option<&'static Sender<Request>> {
    static REQUESTS: OnceLock<Option<Sender<Request>>> = OnceLock::new();
    REQUESTS
        .get_or_init(|| {
            let (requests, receiver) = mpsc::channel();
            std::thread::Builder::new()
                .name("hex-audio-endpoints".into())
                .spawn(move || run(receiver))
                .ok()
                .map(|_| requests)
        })
        .as_ref()
}

struct Request {
    flow: EDataFlow,
    reply: SyncSender<Option<String>>,
}

fn run(requests: Receiver<Request>) {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let enumerator = unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }
    .ok();
    let Some(enumerator) = enumerator else {
        for Request { reply, .. } in requests {
            let _ = reply.send(None);
        }
        return;
    };
    let _notifications = watch_default(&enumerator);
    for Request { flow, reply } in requests {
        let _ = reply.send(endpoint_id_on(&enumerator, flow));
    }
}

fn endpoint_id_on(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }.ok()?;
    let id = unsafe { device.GetId() }.ok()?;
    let text = unsafe { id.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(id.as_ptr().cast_const().cast())) };
    text
}

fn watch_default(enumerator: &IMMDeviceEnumerator) -> Option<IMMNotificationClient> {
    let client: IMMNotificationClient = EndpointNotifications.into();
    unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }
        .ok()
        .map(|()| client)
}

#[implement(IMMNotificationClient)]
struct EndpointNotifications;

impl IMMNotificationClient_Impl for EndpointNotifications_Impl {
    fn OnDeviceStateChanged(
        &self,
        _device_id: &PCWSTR,
        _state: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        notify_input_route_changed();
        notify_output_route_changed();
        Ok(())
    }

    fn OnDeviceAdded(&self, _device_id: &PCWSTR) -> windows::core::Result<()> {
        notify_input_route_changed();
        notify_output_route_changed();
        Ok(())
    }

    fn OnDeviceRemoved(&self, _device_id: &PCWSTR) -> windows::core::Result<()> {
        notify_input_route_changed();
        notify_output_route_changed();
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _device_id: &PCWSTR,
    ) -> windows::core::Result<()> {
        if role == eConsole && flow == eCapture {
            notify_input_route_changed();
        } else if role == eConsole && flow == eRender {
            notify_output_route_changed();
        }
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _device_id: &PCWSTR,
        _key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}
