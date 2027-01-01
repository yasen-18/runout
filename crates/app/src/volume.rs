//! The volume of Windows, as the slider next to the clock has it.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_NOT_FOUND, PROPERTYKEY};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::{Error, HRESULT, PCWSTR, Result, implement};

use crate::log;

/// Before asking again after Windows refused. Doubled each time, up to the longest.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Level {
    /// Of the most there is.
    share: f32,
    muted: bool,
}

impl Level {
    fn heard(self) -> f32 {
        if self.muted { 0.0 } else { self.share }
    }

    /// Turning it up ends the silence, and starts from there.
    fn turned(self, by: f32) -> Self {
        let from = if by > 0.0 { self.heard() } else { self.share };
        Self {
            share: (from + by).clamp(0.0, 1.0),
            muted: self.muted && by <= 0.0,
        }
    }
}

enum Order {
    Turn(f32),
    /// Somebody changed it, perhaps we.
    Changed(Level),
    /// Sound goes somewhere else now.
    NewDevice,
    Stop,
}

pub struct Volume {
    orders: mpsc::Sender<Order>,
    thread: Option<JoinHandle<()>>,
}

impl Volume {
    /// `tell` hears the volume, from 0 to 1: soon, and after every change whoever made it.
    pub fn start(tell: impl Fn(f32) + Send + 'static) -> std::io::Result<Self> {
        let (orders, inbox) = mpsc::channel();
        let sender = orders.clone();
        let thread = std::thread::Builder::new()
            .name("volume".into())
            .spawn(move || run(&inbox, &sender, &tell))?;
        Ok(Self {
            orders,
            thread: Some(thread),
        })
    }

    /// Turns it up or down by a share of the whole. Does not wait, and works on any thread.
    pub fn turner(&self) -> impl Fn(f32) + Send + 'static {
        let orders = self.orders.clone();
        move |by| {
            let _ = orders.send(Order::Turn(by));
        }
    }
}

impl Drop for Volume {
    fn drop(&mut self) {
        let _ = self.orders.send(Order::Stop);
        if let Some(thread) = self.thread.take() {
            // A panic has already been logged.
            let _ = thread.join();
        }
    }
}

fn run(inbox: &mpsc::Receiver<Order>, sender: &mpsc::Sender<Order>, tell: &dyn Fn(f32)) {
    // SAFETY: undone below if it succeeded, on the same thread.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    while let Err(error) = follow(inbox, sender, tell) {
        log::write(&format!("volume: {error}"));
        if !wait(inbox) {
            break;
        }
    }
    if com.is_ok() {
        // SAFETY: balances the call above; every COM object is gone.
        unsafe { CoUninitialize() };
    }
}

/// False if it is time to stop.
fn wait(inbox: &mpsc::Receiver<Order>) -> bool {
    loop {
        match inbox.recv_timeout(LONGEST_PAUSE) {
            Ok(Order::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return false,
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => return true,
        }
    }
}

/// Returns without an error when told to stop.
fn follow(
    inbox: &mpsc::Receiver<Order>,
    sender: &mpsc::Sender<Order>,
    tell: &dyn Fn(f32),
) -> Result<()> {
    let devices = Devices::watch(sender)?;
    let mut pause = FIRST_PAUSE;
    let mut logged: Option<HRESULT> = None;
    let mut report = |error: &Error| {
        if logged.replace(error.code()) != Some(error.code()) {
            log::write(&format!("volume: {error}"));
        }
    };
    loop {
        let opened = Output::open(&devices.all, sender);
        let opened = opened.and_then(|output| Ok((output.level()?, output)));
        let (output, retry) = match opened {
            Ok((level, output)) => {
                pause = FIRST_PAUSE;
                tell(level.heard());
                (Some(output), None)
            }
            // There is nothing to turn until a device appears, and Windows tells of that.
            Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => (None, None),
            Err(error) => {
                report(&error);
                let at = Instant::now() + pause;
                pause = (pause * 2).min(LONGEST_PAUSE);
                (None, Some(at))
            }
        };
        match serve(inbox, output.as_ref(), retry, tell) {
            End::Stop => return Ok(()),
            End::OpenAgain(error) => error.iter().for_each(&mut report),
        }
    }
}

enum End {
    Stop,
    /// Because of a new device, or because this one no longer does what it is told.
    OpenAgain(Option<Error>),
}

/// Carries out orders for as long as that is possible with this device.
fn serve(
    inbox: &mpsc::Receiver<Order>,
    output: Option<&Output>,
    retry: Option<Instant>,
    tell: &dyn Fn(f32),
) -> End {
    loop {
        let order = match retry {
            Some(at) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => inbox.recv().map_err(Into::into),
        };
        let first = match order {
            Ok(order) => order,
            Err(mpsc::RecvTimeoutError::Timeout) => return End::OpenAgain(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => return End::Stop,
        };
        let (mut by, mut new_device) = (0.0, false);
        // Turning gives many orders at once; one answer to all is enough.
        for order in std::iter::once(first).chain(inbox.try_iter()) {
            match order {
                Order::Turn(more) => by += more,
                Order::Changed(level) => tell(level.heard()),
                Order::NewDevice => new_device = true,
                Order::Stop => return End::Stop,
            }
        }
        if by != 0.0
            && let Some(output) = output
            && let Err(error) = output.turn(by)
        {
            return End::OpenAgain(Some(error));
        }
        if new_device {
            return End::OpenAgain(None);
        }
    }
}

/// Everything that can make a sound, and word of which one does.
struct Devices {
    all: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl Devices {
    fn watch(sender: &mpsc::Sender<Order>) -> Result<Self> {
        let client = DeviceEvents(sender.clone()).into();
        // SAFETY: COM is ready on this thread; the client is removed in `drop`.
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            all.RegisterEndpointNotificationCallback(&client)?;
            Ok(Self { all, client })
        }
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        // SAFETY: registered by `watch`.
        let _ = unsafe {
            self.all
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

/// The device that music plays on.
struct Output {
    volume: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl Output {
    fn open(devices: &IMMDeviceEnumerator, sender: &mpsc::Sender<Order>) -> Result<Self> {
        let callback = VolumeEvents(sender.clone()).into();
        // SAFETY: plain COM calls on live objects; the callback is removed in `drop`.
        unsafe {
            let device = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
            volume.RegisterControlChangeNotify(&callback)?;
            Ok(Self { volume, callback })
        }
    }

    fn level(&self) -> Result<Level> {
        // SAFETY: plain COM calls on a live object.
        unsafe {
            Ok(Level {
                share: self.volume.GetMasterVolumeLevelScalar()?,
                muted: self.volume.GetMute()?.as_bool(),
            })
        }
    }

    fn turn(&self, by: f32) -> Result<()> {
        let level = self.level()?;
        self.set(level, level.turned(by))
    }

    fn set(&self, old: Level, new: Level) -> Result<()> {
        // SAFETY: as above; null means that it does not matter who did it.
        unsafe {
            if new.share != old.share {
                self.volume
                    .SetMasterVolumeLevelScalar(new.share, std::ptr::null())?;
            }
            if new.muted != old.muted {
                self.volume.SetMute(new.muted, std::ptr::null())?;
            }
        }
        Ok(())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: registered by `open`.
        let _ = unsafe { self.volume.UnregisterControlChangeNotify(&self.callback) };
    }
}

// Windows calls these on its own threads and forbids waiting there.

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeEvents(mpsc::Sender<Order>);

impl IAudioEndpointVolumeCallback_Impl for VolumeEvents_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        // SAFETY: Windows passes a structure that is valid during the call, or null.
        if let Some(data) = unsafe { data.as_ref() } {
            let _ = self.0.send(Order::Changed(Level {
                share: data.fMasterVolume,
                muted: data.bMuted.as_bool(),
            }));
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceEvents(mpsc::Sender<Order>);

impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        Ok(())
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eMultimedia {
            let _ = self.0.send(Order::NewDevice);
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_stays_within_bounds_and_ends_silence() {
        let level = |share, muted| Level { share, muted };
        let loud = level(0.9, false);
        assert_eq!(loud.turned(0.3), level(1.0, false));
        assert_eq!(loud.turned(-2.0), level(0.0, false));
        let silent = level(0.5, true);
        assert_eq!(silent.heard(), 0.0);
        assert_eq!(silent.turned(0.25), level(0.25, false));
        assert_eq!(silent.turned(-0.25), level(0.25, true));
        assert_eq!(silent.turned(0.0), silent);
    }

    /// Changes the PC's volume by one hundredth for a moment.
    #[test]
    #[ignore = "changes the volume of the PC"]
    fn the_volume_of_windows_follows_and_is_heard_of() {
        let (sender, told) = mpsc::channel();
        let volume = Volume::start(move |level| {
            let _ = sender.send(level);
        })
        .expect("started");
        let next = || told.recv_timeout(Duration::from_secs(5)).expect("told");
        let before = next();
        let by = if before < 0.5 { 0.01 } else { -0.01 };
        let turn = volume.turner();
        turn(by);
        let during = next();
        turn(-by);
        let after = next();
        assert!((during - before - by).abs() < 0.002, "{before} {during}");
        assert!((after - before).abs() < 0.002, "{before} {after}");
    }
}
