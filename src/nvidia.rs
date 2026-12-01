//! NVIDIA driver tweak so Lyrica stays visible over Minecraft in (borderless) fullscreen:
//! sets "Vulkan/OpenGL present method" = "Prefer layered on DXGI Swapchain" in the driver's own
//! "Minecraft" profile. OpenGL then presents through DXGI like a normal window, so overlays show.
//!
//! Function ids are from NVIDIA's public `nvapi_interface.h`; the setting id/value from
//! `NvApiDriverSettings.h` (OGL_CPL_PREFER_DXPRESENT, PREFER_ENABLED = 1).

use std::ffi::c_void;
use windows::core::{s, w, HSTRING};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const SETTING_ID: u32 = 0x20D6_90F8;
const LAYERED: u32 = 1;
const PROFILE: &str = "Minecraft";
const SETTING_SIZE: usize = 12320; // sizeof(NVDRS_SETTING_V1)
const VALUE_OFFSET: usize = 4 + 4096 + 20 + 4100; // u32CurrentValue
const ERR_PRIVILEGE: i32 = -137; // NVAPI_INVALID_USER_PRIVILEGE
const ERR_SETTING_NOT_FOUND: i32 = -160;

type QueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;
type Init = unsafe extern "C" fn() -> i32;
type CreateSession = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type SessionFn = unsafe extern "C" fn(*mut c_void) -> i32;
type FindProfile = unsafe extern "C" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32;
type GetSetting = unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut u8) -> i32;
type SetSetting = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut u8) -> i32;
type DeleteSetting = unsafe extern "C" fn(*mut c_void, *mut c_void, u32) -> i32;

struct Api {
    create: CreateSession,
    destroy: SessionFn,
    load: SessionFn,
    save: SessionFn,
    find: FindProfile,
    get: GetSetting,
    set: SetSetting,
    del: DeleteSetting,
}

fn api() -> Option<Api> {
    unsafe {
        let lib = LoadLibraryW(w!("nvapi64.dll")).ok()?;
        let qi: QueryInterface = std::mem::transmute(GetProcAddress(lib, s!("nvapi_QueryInterface"))?);
        let get = |id: u32| -> Option<*mut c_void> {
            let p = qi(id);
            if p.is_null() { None } else { Some(p) }
        };
        let init: Init = std::mem::transmute(get(0x0150_E828)?);
        if init() != 0 {
            return None;
        }
        Some(Api {
            create: std::mem::transmute::<*mut c_void, CreateSession>(get(0x0694_D52E)?),
            destroy: std::mem::transmute::<*mut c_void, SessionFn>(get(0xDAD9_CFF8)?),
            load: std::mem::transmute::<*mut c_void, SessionFn>(get(0x375D_BD6B)?),
            save: std::mem::transmute::<*mut c_void, SessionFn>(get(0xFCBC_7E14)?),
            find: std::mem::transmute::<*mut c_void, FindProfile>(get(0x7E4A_9A0B)?),
            get: std::mem::transmute::<*mut c_void, GetSetting>(get(0x73BF_8338)?),
            set: std::mem::transmute::<*mut c_void, SetSetting>(get(0x577D_D202)?),
            del: std::mem::transmute::<*mut c_void, DeleteSetting>(get(0xE4A2_6362)?),
        })
    }
}

struct Session<'a> {
    api: &'a Api,
    h: *mut c_void,
    profile: *mut c_void,
}

impl<'a> Session<'a> {
    fn open(api: &'a Api) -> Option<Self> {
        unsafe {
            let mut h = std::ptr::null_mut();
            if (api.create)(&mut h) != 0 {
                return None;
            }
            let mut s = Session { api, h, profile: std::ptr::null_mut() };
            if (api.load)(h) != 0 {
                return None;
            }
            let name: Vec<u16> = PROFILE.encode_utf16().chain(std::iter::once(0)).collect();
            if (api.find)(h, name.as_ptr(), &mut s.profile) != 0 {
                return None;
            }
            Some(s)
        }
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.api.destroy)(self.h);
        }
    }
}

fn setting_buf() -> Vec<u8> {
    // Generous buffer; the driver checks the version field, not the allocation.
    let mut b = vec![0u8; 16384];
    b[0..4].copy_from_slice(&((SETTING_SIZE as u32) | (1 << 16)).to_le_bytes());
    b
}

/// None = no NVIDIA driver / no Minecraft profile. Some(true) = fix is active.
pub fn status() -> Option<bool> {
    let api = api()?;
    let s = Session::open(&api)?;
    let mut b = setting_buf();
    let r = unsafe { (api.get)(s.h, s.profile, SETTING_ID, b.as_mut_ptr()) };
    match r {
        0 => {
            let loc = u32::from_le_bytes(b[4 + 4096 + 8..4 + 4096 + 12].try_into().ok()?);
            let cur = u32::from_le_bytes(b[VALUE_OFFSET..VALUE_OFFSET + 4].try_into().ok()?);
            Some(loc == 0 && cur == LAYERED)
        }
        ERR_SETTING_NOT_FOUND => Some(false),
        _ => Some(false),
    }
}

pub enum SetResult {
    Done,
    NeedsAdmin,
    Failed(i32),
}

/// Turns the fix on (layered DXGI) or off (back to the driver default).
pub fn set(on: bool) -> SetResult {
    let Some(api) = api() else { return SetResult::Failed(-6) };
    let Some(s) = Session::open(&api) else { return SetResult::Failed(-163) };
    unsafe {
        let r = if on {
            let mut b = setting_buf();
            b[4 + 4096..4 + 4096 + 4].copy_from_slice(&SETTING_ID.to_le_bytes()); // settingId
            b[4 + 4096 + 4..4 + 4096 + 8].copy_from_slice(&0u32.to_le_bytes()); // NVDRS_DWORD_TYPE
            b[VALUE_OFFSET..VALUE_OFFSET + 4].copy_from_slice(&LAYERED.to_le_bytes());
            (api.set)(s.h, s.profile, b.as_mut_ptr())
        } else {
            match (api.del)(s.h, s.profile, SETTING_ID) {
                ERR_SETTING_NOT_FOUND => 0,
                r => r,
            }
        };
        if r == ERR_PRIVILEGE {
            return SetResult::NeedsAdmin;
        }
        if r != 0 {
            return SetResult::Failed(r);
        }
        match (api.save)(s.h) {
            0 => SetResult::Done,
            ERR_PRIVILEGE => SetResult::NeedsAdmin,
            r => SetResult::Failed(r),
        }
    }
}

/// Runs `lyrica.exe --nvidia-fix on|off` elevated (Windows asks the user first).
pub fn set_elevated(on: bool) {
    let Ok(exe) = std::env::current_exe() else { return };
    unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            &HSTRING::from(exe.as_os_str()),
            &HSTRING::from(if on { "--nvidia-fix on" } else { "--nvidia-fix off" }),
            None,
            SW_HIDE,
        );
    }
}
