//! Monitor model names ("DELL U2415") for Windows display device names (`\\.\DISPLAY2`).
#![allow(unsafe_code)]

use std::collections::HashMap;

use windows_sys::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};

fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end]).trim().to_owned()
}

/// GDI device name → monitor model name, for active displays that report one.
/// Mirrored displays (one source, two monitors) join their names with " + ".
pub fn model_names() -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    let (mut n_paths, mut n_modes) = (0u32, 0u32);
    // SAFETY: plain out-parameters.
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n_paths, &mut n_modes) }
        != 0
    {
        return out;
    }
    // SAFETY: these are plain-data C structs; all-zero is a valid value.
    let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> =
        vec![unsafe { std::mem::zeroed() }; n_paths as usize];
    let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> =
        vec![unsafe { std::mem::zeroed() }; n_modes as usize];
    // SAFETY: the buffers hold the element counts passed with them.
    let r = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut n_paths,
            paths.as_mut_ptr(),
            &mut n_modes,
            modes.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    if r != 0 {
        return out;
    }
    paths.truncate(n_paths as usize);
    for p in &paths {
        // SAFETY: as above, all-zero plain data; the header says which struct it is.
        let mut src: DISPLAYCONFIG_SOURCE_DEVICE_NAME = unsafe { std::mem::zeroed() };
        src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        src.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        src.header.adapterId = p.sourceInfo.adapterId;
        src.header.id = p.sourceInfo.id;
        // SAFETY: the header starts a struct of the size it gives.
        if unsafe { DisplayConfigGetDeviceInfo(&mut src.header) } != 0 {
            continue;
        }
        let mut tgt: DISPLAYCONFIG_TARGET_DEVICE_NAME = unsafe { std::mem::zeroed() };
        tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        tgt.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        tgt.header.adapterId = p.targetInfo.adapterId;
        tgt.header.id = p.targetInfo.id;
        // SAFETY: as above.
        if unsafe { DisplayConfigGetDeviceInfo(&mut tgt.header) } != 0 {
            continue;
        }
        let gdi = wide(&src.viewGdiDeviceName);
        let model = wide(&tgt.monitorFriendlyDeviceName);
        if gdi.is_empty() || model.is_empty() {
            continue;
        }
        out.entry(gdi)
            .and_modify(|m| {
                if !m.split(" + ").any(|x| x == model) {
                    m.push_str(" + ");
                    m.push_str(&model);
                }
            })
            .or_insert(model);
    }
    out
}
