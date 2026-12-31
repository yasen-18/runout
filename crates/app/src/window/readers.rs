//! What screen readers are told about the sliders.
//!
//! A slider of Windows only says how far along its knob is. Older readers get the text beside it
//! in place of that. Newer ones (UI Automation) get it in addition, as web browsers do it, because
//! programs that move a slider for the user count in places of the knob.

use std::cell::RefCell;

use windows::Win32::Foundation::{E_INVALIDARG, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CAccPropServices, IAccPropServices, IRawElementProviderHwndOverride,
    IRawElementProviderHwndOverride_Impl, IRawElementProviderSimple,
    IRawElementProviderSimple_Impl, IValueProvider, IValueProvider_Impl, PROPID_ACC_VALUE,
    ProviderOptions, ProviderOptions_OverrideProvider, ProviderOptions_ServerSideProvider,
    ProviderOptions_UseComThreading, UIA_E_ELEMENTNOTENABLED, UIA_PATTERN_ID, UIA_PROPERTY_ID,
    UIA_ValuePatternId, UIA_ValueValuePropertyId, UiaClientsAreListening, UiaDisconnectProvider,
    UiaHostProviderFromHwnd, UiaRaiseAutomationPropertyChangedEvent, UiaReturnRawElementProvider,
    UiaRootObjectId,
};
use windows::Win32::UI::Controls::TBM_SETPOSNOTIFY;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{CHILDID_SELF, OBJID_CLIENT};
use windows::core::{
    BOOL, BSTR, Error, HSTRING, IUnknown, IUnknownImpl, Interface, PCWSTR, Result, implement,
};

use super::layout::Action;
use super::send;
use super::sliders::{self, Scale};
use crate::log;
use crate::settings::Store;

pub struct Readers {
    /// For older readers.
    notes: Option<IAccPropServices>,
    window: HWND,
    /// For newer ones.
    root: IRawElementProviderSimple,
    sliders: Vec<Slider>,
}

struct Slider {
    handle: HWND,
    provider: IRawElementProviderSimple,
    told: RefCell<String>,
}

impl Readers {
    pub fn new(window: HWND, sliders: &[(HWND, Action)], store: &Store) -> Self {
        // SAFETY: a plain COM call; the object stays on this thread.
        let notes = unsafe { CoCreateInstance(&CAccPropServices, None, CLSCTX_INPROC_SERVER) }
            .inspect_err(|error| log::write(&format!("values for screen readers: {error}")))
            .ok();
        let sliders: Vec<_> = sliders
            .iter()
            .map(|&(handle, action)| Slider {
                handle,
                provider: Value {
                    slider: handle,
                    action,
                    store: store.clone(),
                }
                .into(),
                told: RefCell::default(),
            })
            .collect();
        let overrides = sliders.iter().map(|s| (s.handle, s.provider.clone()));
        let root = Root {
            window,
            sliders: overrides.collect(),
        };
        Self {
            notes,
            window,
            root: root.into(),
            sliders,
        }
    }

    /// The text beside a slider is, or is about to be, another one.
    pub fn tell(&self, slider: HWND, value: &str) {
        let Some(slider) = self.sliders.iter().find(|s| s.handle == slider) else {
            return;
        };
        if *slider.told.borrow() == value {
            return;
        }
        let before = slider.told.replace(value.into());
        if let Some(notes) = &self.notes {
            // SAFETY: our own control; the text is copied.
            let _ = unsafe {
                notes.SetHwndPropStr(
                    slider.handle,
                    OBJID_CLIENT.0 as u32,
                    CHILDID_SELF,
                    PROPID_ACC_VALUE,
                    &HSTRING::from(value),
                )
            };
        }
        // SAFETY: our own provider and values.
        unsafe {
            if !before.is_empty() && UiaClientsAreListening().as_bool() {
                let _ = UiaRaiseAutomationPropertyChangedEvent(
                    &slider.provider,
                    UIA_ValueValuePropertyId,
                    &VARIANT::from(&*before),
                    &VARIANT::from(value),
                );
            }
        }
    }

    /// The answer to WM_GETOBJECT, if it is ours to give.
    pub fn answer(&self, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        // Only the lower half is meant.
        (lparam.0 as i32 == UiaRootObjectId).then(|| {
            // SAFETY: passes on the message's own arguments.
            unsafe { UiaReturnRawElementProvider(self.window, wparam, lparam, &self.root) }
        })
    }

    /// Windows wants everything back before the controls are gone.
    pub fn leave(&self) {
        // SAFETY: our own window, controls and providers, which still exist.
        unsafe {
            for slider in &self.sliders {
                if let Some(notes) = &self.notes {
                    let _ = notes.ClearHwndProps(
                        slider.handle,
                        OBJID_CLIENT.0 as u32,
                        CHILDID_SELF,
                        &[PROPID_ACC_VALUE],
                    );
                }
                let _ = UiaDisconnectProvider(&slider.provider);
            }
            // This is how Windows is told that no more questions will be answered.
            UiaReturnRawElementProvider(self.window, WPARAM(0), LPARAM(0), None);
            let _ = UiaDisconnectProvider(&self.root);
        }
    }
}

/// The window itself, only there to add to what Windows says about the sliders.
#[implement(IRawElementProviderSimple, IRawElementProviderHwndOverride)]
struct Root {
    window: HWND,
    sliders: Vec<(HWND, IRawElementProviderSimple)>,
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<IUnknown> {
        Err(Error::empty())
    }

    fn GetPropertyValue(&self, _: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(VARIANT::default())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        // SAFETY: fails if the window is gone.
        unsafe { UiaHostProviderFromHwnd(self.window) }
    }
}

impl IRawElementProviderHwndOverride_Impl for Root_Impl {
    fn GetOverrideProviderForHwnd(&self, handle: HWND) -> Result<IRawElementProviderSimple> {
        let slider = self.sliders.iter().find(|(slider, _)| *slider == handle);
        slider
            .map(|(_, provider)| provider.clone())
            .ok_or_else(Error::empty)
    }
}

/// Adds the text beside it to a slider.
#[implement(IRawElementProviderSimple, IValueProvider)]
struct Value {
    slider: HWND,
    action: Action,
    store: Store,
}

impl IRawElementProviderSimple_Impl for Value_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider
            | ProviderOptions_OverrideProvider
            | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        if pattern == UIA_ValuePatternId {
            self.to_interface::<IValueProvider>().cast()
        } else {
            Err(Error::empty())
        }
    }

    fn GetPropertyValue(&self, _: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(VARIANT::default())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        // SAFETY: fails if the control is gone.
        unsafe { UiaHostProviderFromHwnd(self.slider) }
    }
}

impl IValueProvider_Impl for Value_Impl {
    /// Takes the texts that the slider can show.
    fn SetValue(&self, wanted: &PCWSTR) -> Result<()> {
        // SAFETY: a stale handle counts as switched off.
        if !unsafe { IsWindowEnabled(self.slider) }.as_bool() {
            return Err(Error::from_hresult(windows::core::HRESULT(
                UIA_E_ELEMENTNOTENABLED as i32,
            )));
        }
        // SAFETY: the caller's text, valid during the call.
        let wanted = unsafe { wanted.to_string() }?;
        let mut settings = self.store.get();
        let steps = Scale::of(self.action).map_or(0, |scale| scale.steps());
        let step = (0..=steps).find(|step| {
            sliders::set(&mut settings, self.action, *step);
            sliders::text(&settings, self.action) == wanted.trim()
        });
        let step = step.ok_or_else(|| Error::from_hresult(E_INVALIDARG))?;
        // As if the user moved it, so the window takes it in.
        send(self.slider, TBM_SETPOSNOTIFY, 0, step as isize);
        Ok(())
    }

    fn Value(&self) -> Result<BSTR> {
        Ok(sliders::text(&self.store.get(), self.action).into())
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        // SAFETY: a stale handle counts as switched off.
        Ok((!unsafe { IsWindowEnabled(self.slider) }.as_bool()).into())
    }
}
