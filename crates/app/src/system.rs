//! Windows settings that call for a calmer picture.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWERBROADCAST_SETTING, PowerSettingRegisterNotification,
};
use windows::Win32::System::SystemServices::GUID_POWER_SAVING_STATUS;
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_POWERSETTINGCHANGE, SPI_GETCLIENTAREAANIMATION,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{BOOL, GUID};

/// Energy Saver of Windows 11 24H2 and later, from the Windows SDK's winnt.h. Earlier versions
/// have only battery saver, `GUID_POWER_SAVING_STATUS`.
const GUID_ENERGY_SAVER_STATUS: GUID = GUID::from_u128(0x550e8400_e29b_41d4_a716_446655440000);

/// Settings > Accessibility > Visual effects > Animation effects.
pub fn animations_on() -> bool {
    let mut on = BOOL::from(true);
    // SAFETY: this query writes one BOOL. If it fails, `on` keeps the usual setting.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    on.as_bool()
}

struct Watch {
    energy_saver: AtomicBool,
    battery_saver: AtomicBool,
    tell: Box<dyn Fn(bool) + Send + Sync>,
}

/// Calls `tell` with whether Energy Saver is on: soon after this, and on every change. It runs on
/// a thread of Windows and must return quickly.
///
/// Watching lasts as long as the program, so that no late call can find its data gone.
pub fn watch_energy_saver(tell: impl Fn(bool) + Send + Sync + 'static) -> Result<(), String> {
    let watch: &'static Watch = Box::leak(Box::new(Watch {
        energy_saver: AtomicBool::new(false),
        battery_saver: AtomicBool::new(false),
        tell: Box::new(tell),
    }));
    let recipient: &'static _ = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(changed),
        Context: std::ptr::from_ref(watch).cast_mut().cast::<c_void>(),
    }));
    for setting in [GUID_ENERGY_SAVER_STATUS, GUID_POWER_SAVING_STATUS] {
        let mut registration = std::ptr::null_mut();
        // SAFETY: with DEVICE_NOTIFY_CALLBACK the recipient is this structure. It and the watch
        // it points to are never freed.
        let result = unsafe {
            PowerSettingRegisterNotification(
                &setting,
                DEVICE_NOTIFY_CALLBACK,
                HANDLE(std::ptr::from_ref(recipient).cast_mut().cast::<c_void>()),
                &mut registration,
            )
        };
        if result != ERROR_SUCCESS {
            return Err(format!("cannot watch Energy Saver: error {}", result.0));
        }
    }
    Ok(())
}

unsafe extern "system" fn changed(context: *const c_void, kind: u32, data: *const c_void) -> u32 {
    if kind == PBT_POWERSETTINGCHANGE && !data.is_null() {
        // SAFETY: the context is the leaked `Watch`, and for this kind of call Windows passes a
        // POWERBROADCAST_SETTING followed by its data. Both settings are a 32-bit number, which
        // the length confirms before it is read.
        let (watch, setting, value) = unsafe {
            let header = data.cast::<POWERBROADCAST_SETTING>();
            if (&raw const (*header).DataLength).read_unaligned() != 4 {
                return 0;
            }
            (
                &*context.cast::<Watch>(),
                (&raw const (*header).PowerSetting).read_unaligned(),
                (&raw const (*header).Data).cast::<u32>().read_unaligned(),
            )
        };
        let flag = if setting == GUID_ENERGY_SAVER_STATUS {
            &watch.energy_saver
        } else {
            &watch.battery_saver
        };
        flag.store(value != 0, Ordering::Relaxed);
        let on = [&watch.energy_saver, &watch.battery_saver]
            .iter()
            .any(|flag| flag.load(Ordering::Relaxed));
        (watch.tell)(on);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Only reads settings, so it cannot say more than that Windows answers.
    #[test]
    fn windows_tells_the_current_setting_at_once() {
        let (sender, receiver) = std::sync::mpsc::channel();
        watch_energy_saver(move |on| {
            let _ = sender.send(on);
        })
        .expect("registered");
        receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("the current setting");
        let _ = animations_on();
    }

    #[test]
    fn either_kind_of_saver_counts() {
        #[repr(C)]
        struct Message {
            setting: GUID,
            length: u32,
            value: u32,
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        let watch = Watch {
            energy_saver: AtomicBool::new(false),
            battery_saver: AtomicBool::new(false),
            tell: Box::new(move |on| sender.send(on).expect("test listens")),
        };
        let told = |setting, length, value| {
            let message = Message {
                setting,
                length,
                value,
            };
            // SAFETY: both pointers are valid during the call and have the promised layout.
            unsafe {
                changed(
                    (&raw const watch).cast(),
                    PBT_POWERSETTINGCHANGE,
                    (&raw const message).cast(),
                )
            };
            receiver.try_recv().ok()
        };
        assert_eq!(told(GUID_ENERGY_SAVER_STATUS, 4, 2), Some(true));
        assert_eq!(told(GUID_POWER_SAVING_STATUS, 4, 0), Some(true));
        assert_eq!(told(GUID_ENERGY_SAVER_STATUS, 4, 0), Some(false));
        assert_eq!(told(GUID_POWER_SAVING_STATUS, 4, 1), Some(true));
        assert_eq!(told(GUID_POWER_SAVING_STATUS, 1, 0), None);
    }
}
