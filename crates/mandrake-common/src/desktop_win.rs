#[cfg(target_os = "windows")]
use core::ffi::c_void;
#[cfg(target_os = "windows")]
use core::ptr::{self, NonNull};
use std::path::Path;
#[cfg(target_os = "windows")]
use std::path::PathBuf;

#[cfg(target_os = "windows")]
use crate::desktop::sanitize_dialog_text;
use crate::desktop::{DialogKind, clean_extensions};

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const S_OK: i32 = 0;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const S_FALSE: i32 = 1;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const HRESULT_ERROR_CANCELLED: i32 = 0x8007_04C7u32 as i32;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const COINIT_APARTMENTTHREADED: u32 = 0x2;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const CLSCTX_INPROC_SERVER: u32 = 0x1;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const FOS_OVERWRITEPROMPT: u32 = 0x0000_0002;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const FOS_NOCHANGEDIR: u32 = 0x0000_0008;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const FOS_PICKFOLDERS: u32 = 0x0000_0020;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const FOS_FORCEFILESYSTEM: u32 = 0x0000_0040;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const FOS_ALLOWMULTISELECT: u32 = 0x0000_0200;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const FOS_PATHMUSTEXIST: u32 = 0x0000_0800;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const FOS_FILEMUSTEXIST: u32 = 0x0000_1000;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const MB_OK: u32 = 0x0000_0000;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const MB_ICONERROR: u32 = 0x0000_0010;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const MB_ICONWARNING: u32 = 0x0000_0030;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const MB_SETFOREGROUND: u32 = 0x0001_0000;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const SW_SHOWNORMAL: i32 = 1;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod ffi_types {
    use core::ffi::c_void;
    use core::mem::{offset_of, size_of};

    pub type Hresult = i32;

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Guid {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    impl Guid {
        pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
            Self {
                data1,
                data2,
                data3,
                data4,
            }
        }
    }

    pub const CLSID_FILE_OPEN_DIALOG: Guid = Guid::new(
        0xdc1c_5a9c,
        0xe88a,
        0x4dde,
        [0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7],
    );
    pub const IID_IFILE_OPEN_DIALOG: Guid = Guid::new(
        0xd57c_7288,
        0xd4ad,
        0x4768,
        [0xbe, 0x02, 0x9d, 0x96, 0x95, 0x32, 0xd9, 0x60],
    );
    pub const CLSID_FILE_SAVE_DIALOG: Guid = Guid::new(
        0xc0b4_e2f3,
        0xba21,
        0x4773,
        [0x8d, 0xba, 0x33, 0x5e, 0xc9, 0x46, 0xeb, 0x8b],
    );
    pub const IID_IFILE_SAVE_DIALOG: Guid = Guid::new(
        0x84bc_cd23,
        0x5fde,
        0x4cdb,
        [0xae, 0xa4, 0xaf, 0x64, 0xb8, 0x3d, 0x78, 0xab],
    );
    pub const IID_ISHELL_ITEM: Guid = Guid::new(
        0x4382_6d1e,
        0xe718,
        0x42ee,
        [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe],
    );

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct ComdlgFilterspec {
        pub psz_name: *const u16,
        pub psz_spec: *const u16,
    }

    #[repr(C)]
    pub struct IUnknownVtbl {
        pub query_interface: unsafe extern "system" fn(
            this: *mut c_void,
            riid: *const Guid,
            ppv_object: *mut *mut c_void,
        ) -> Hresult,
        pub add_ref: unsafe extern "system" fn(this: *mut c_void) -> u32,
        pub release: unsafe extern "system" fn(this: *mut c_void) -> u32,
    }

    #[repr(C)]
    pub struct IShellItem {
        pub lp_vtbl: *const IShellItemVtbl,
    }

    #[repr(C)]
    pub struct IShellItemVtbl {
        pub unknown: IUnknownVtbl,
        pub bind_to_handler: unsafe extern "system" fn(
            this: *mut IShellItem,
            pbc: *mut c_void,
            bhid: *const Guid,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> Hresult,
        pub get_parent:
            unsafe extern "system" fn(this: *mut IShellItem, ppsi: *mut *mut IShellItem) -> Hresult,
        pub get_display_name: unsafe extern "system" fn(
            this: *mut IShellItem,
            sigdn_name: u32,
            ppsz_name: *mut *mut u16,
        ) -> Hresult,
        pub get_attributes: unsafe extern "system" fn(
            this: *mut IShellItem,
            sfgao_mask: u32,
            psfgao_attribs: *mut u32,
        ) -> Hresult,
        pub compare: unsafe extern "system" fn(
            this: *mut IShellItem,
            psi: *mut IShellItem,
            hint: u32,
            pi_order: *mut i32,
        ) -> Hresult,
    }

    #[repr(C)]
    pub struct IShellItemArray {
        pub lp_vtbl: *const IShellItemArrayVtbl,
    }

    #[repr(C)]
    pub struct IShellItemArrayVtbl {
        pub unknown: IUnknownVtbl,
        pub bind_to_handler: unsafe extern "system" fn(
            this: *mut IShellItemArray,
            pbc: *mut c_void,
            bhid: *const Guid,
            riid: *const Guid,
            ppv_out: *mut *mut c_void,
        ) -> Hresult,
        pub get_property_store: unsafe extern "system" fn(
            this: *mut IShellItemArray,
            flags: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> Hresult,
        pub get_property_description_list: unsafe extern "system" fn(
            this: *mut IShellItemArray,
            key_type: *const c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> Hresult,
        pub get_attributes: unsafe extern "system" fn(
            this: *mut IShellItemArray,
            attrib_flags: u32,
            sfgao_mask: u32,
            psfgao_attribs: *mut u32,
        ) -> Hresult,
        pub get_count: unsafe extern "system" fn(
            this: *mut IShellItemArray,
            pdw_num_items: *mut u32,
        ) -> Hresult,
        pub get_item_at: unsafe extern "system" fn(
            this: *mut IShellItemArray,
            dw_index: u32,
            ppsi: *mut *mut IShellItem,
        ) -> Hresult,
        pub enum_items: unsafe extern "system" fn(
            this: *mut IShellItemArray,
            ppenum_shell_items: *mut *mut c_void,
        ) -> Hresult,
    }

    #[repr(C)]
    pub struct IFileDialog {
        pub lp_vtbl: *const IFileDialogVtbl,
    }

    #[repr(C)]
    pub struct IFileDialogVtbl {
        pub unknown: IUnknownVtbl,
        pub show:
            unsafe extern "system" fn(this: *mut IFileDialog, hwnd_owner: *mut c_void) -> Hresult,
        pub set_file_types: unsafe extern "system" fn(
            this: *mut IFileDialog,
            c_file_types: u32,
            rg_filter_spec: *const ComdlgFilterspec,
        ) -> Hresult,
        pub set_file_type_index:
            unsafe extern "system" fn(this: *mut IFileDialog, i_file_type: u32) -> Hresult,
        pub get_file_type_index:
            unsafe extern "system" fn(this: *mut IFileDialog, pi_file_type: *mut u32) -> Hresult,
        pub advise: unsafe extern "system" fn(
            this: *mut IFileDialog,
            pfde: *mut c_void,
            pdw_cookie: *mut u32,
        ) -> Hresult,
        pub unadvise: unsafe extern "system" fn(this: *mut IFileDialog, dw_cookie: u32) -> Hresult,
        pub set_options: unsafe extern "system" fn(this: *mut IFileDialog, fos: u32) -> Hresult,
        pub get_options:
            unsafe extern "system" fn(this: *mut IFileDialog, pfos: *mut u32) -> Hresult,
        pub set_default_folder:
            unsafe extern "system" fn(this: *mut IFileDialog, psi: *mut IShellItem) -> Hresult,
        pub set_folder:
            unsafe extern "system" fn(this: *mut IFileDialog, psi: *mut IShellItem) -> Hresult,
        pub get_folder: unsafe extern "system" fn(
            this: *mut IFileDialog,
            ppsi: *mut *mut IShellItem,
        ) -> Hresult,
        pub get_current_selection: unsafe extern "system" fn(
            this: *mut IFileDialog,
            ppsi: *mut *mut IShellItem,
        ) -> Hresult,
        pub set_file_name:
            unsafe extern "system" fn(this: *mut IFileDialog, psz_name: *const u16) -> Hresult,
        pub get_file_name:
            unsafe extern "system" fn(this: *mut IFileDialog, psz_name: *mut *mut u16) -> Hresult,
        pub set_title:
            unsafe extern "system" fn(this: *mut IFileDialog, psz_title: *const u16) -> Hresult,
        pub set_ok_button_label:
            unsafe extern "system" fn(this: *mut IFileDialog, psz_text: *const u16) -> Hresult,
        pub set_file_name_label:
            unsafe extern "system" fn(this: *mut IFileDialog, psz_label: *const u16) -> Hresult,
        pub get_result: unsafe extern "system" fn(
            this: *mut IFileDialog,
            ppsi: *mut *mut IShellItem,
        ) -> Hresult,
        pub add_place: unsafe extern "system" fn(
            this: *mut IFileDialog,
            psi: *mut IShellItem,
            fdap: u32,
        ) -> Hresult,
        pub set_default_extension: unsafe extern "system" fn(
            this: *mut IFileDialog,
            psz_default_extension: *const u16,
        ) -> Hresult,
        pub close: unsafe extern "system" fn(this: *mut IFileDialog, hr: Hresult) -> Hresult,
        pub set_client_guid:
            unsafe extern "system" fn(this: *mut IFileDialog, guid: *const Guid) -> Hresult,
        pub clear_client_data: unsafe extern "system" fn(this: *mut IFileDialog) -> Hresult,
        pub set_filter:
            unsafe extern "system" fn(this: *mut IFileDialog, p_filter: *mut c_void) -> Hresult,
    }

    #[repr(C)]
    pub struct IFileOpenDialog {
        pub lp_vtbl: *const IFileOpenDialogVtbl,
    }

    #[repr(C)]
    pub struct IFileOpenDialogVtbl {
        pub dialog: IFileDialogVtbl,
        pub get_results: unsafe extern "system" fn(
            this: *mut IFileOpenDialog,
            ppenum: *mut *mut IShellItemArray,
        ) -> Hresult,
        pub get_selected_items: unsafe extern "system" fn(
            this: *mut IFileOpenDialog,
            ppsai: *mut *mut IShellItemArray,
        ) -> Hresult,
    }

    #[repr(C)]
    pub struct IFileSaveDialog {
        pub lp_vtbl: *const IFileSaveDialogVtbl,
    }

    #[repr(C)]
    pub struct IFileSaveDialogVtbl {
        pub dialog: IFileDialogVtbl,
        pub set_save_as_item:
            unsafe extern "system" fn(this: *mut IFileSaveDialog, psi: *mut IShellItem) -> Hresult,
        pub set_properties:
            unsafe extern "system" fn(this: *mut IFileSaveDialog, p_store: *mut c_void) -> Hresult,
        pub set_collected_properties: unsafe extern "system" fn(
            this: *mut IFileSaveDialog,
            p_list: *mut c_void,
            f_append_default: i32,
        ) -> Hresult,
        pub get_properties: unsafe extern "system" fn(
            this: *mut IFileSaveDialog,
            pp_store: *mut *mut c_void,
        ) -> Hresult,
        pub apply_properties: unsafe extern "system" fn(
            this: *mut IFileSaveDialog,
            psi: *mut IShellItem,
            p_store: *mut c_void,
            hwnd: *mut c_void,
            p_sink: *mut c_void,
        ) -> Hresult,
    }

    const PTR: usize = size_of::<usize>();
    const _: () = assert!(size_of::<Guid>() == 16);
    const _: () = assert!(size_of::<ComdlgFilterspec>() == 2 * PTR);
    const _: () = assert!(size_of::<IUnknownVtbl>() == 3 * PTR);
    const _: () = assert!(size_of::<IShellItemVtbl>() == 8 * PTR);
    const _: () = assert!(size_of::<IShellItemArrayVtbl>() == 10 * PTR);
    const _: () = assert!(size_of::<IFileDialogVtbl>() == 27 * PTR);
    const _: () = assert!(size_of::<IFileOpenDialogVtbl>() == 29 * PTR);
    const _: () = assert!(size_of::<IFileSaveDialogVtbl>() == 32 * PTR);

    const _: () = assert!(offset_of!(IShellItemVtbl, get_display_name) == 5 * PTR);
    const _: () = assert!(offset_of!(IShellItemArrayVtbl, get_count) == 7 * PTR);
    const _: () = assert!(offset_of!(IShellItemArrayVtbl, get_item_at) == 8 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, show) == 3 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, set_file_types) == 4 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, set_file_type_index) == 5 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, set_options) == 9 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, get_options) == 10 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, set_folder) == 12 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, set_file_name) == 15 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, set_title) == 17 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, get_result) == 20 * PTR);
    const _: () = assert!(offset_of!(IFileDialogVtbl, set_default_extension) == 22 * PTR);
    const _: () = assert!(offset_of!(IFileOpenDialogVtbl, get_results) == 27 * PTR);
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn encode_wide_nul(text: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(text.len() + 1);
    for unit in text.encode_utf16() {
        if unit != 0 {
            out.push(unit);
        }
    }
    out.push(0);
    out
}

#[cfg(test)]
fn decode_wide_slice(units: &[u16]) -> String {
    let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..len])
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn strip_verbatim_prefix_wide(units: &[u16]) -> Vec<u16> {
    const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    if !units.starts_with(&VERBATIM) {
        return units.to_vec();
    }
    let rest = &units[VERBATIM.len()..];
    if rest.len() >= 4
        && (rest[0] == b'U' as u16 || rest[0] == b'u' as u16)
        && (rest[1] == b'N' as u16 || rest[1] == b'n' as u16)
        && (rest[2] == b'C' as u16 || rest[2] == b'c' as u16)
        && rest[3] == b'\\' as u16
    {
        let mut unc = Vec::with_capacity(rest.len() - 2);
        unc.push(b'\\' as u16);
        unc.push(b'\\' as u16);
        unc.extend_from_slice(&rest[4..]);
        unc
    } else {
        rest.to_vec()
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn is_url_wide(units: &[u16]) -> bool {
    let mut idx = 0usize;
    while idx < units.len() && units[idx] != b':' as u16 {
        let Some(byte) = u8::try_from(units[idx]).ok().filter(|b| b.is_ascii()) else {
            return false;
        };
        let valid = if idx == 0 {
            byte.is_ascii_alphabetic()
        } else {
            byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')
        };
        if !valid {
            return false;
        }
        idx += 1;
    }
    if idx < 2 || idx >= units.len() {
        return false;
    }
    if units.get(idx + 1..idx + 3) == Some(&[b'/' as u16, b'/' as u16]) {
        return true;
    }
    idx == 6
        && units[..6]
            .iter()
            .zip(b"mailto")
            .all(|(&u, &b)| u8::try_from(u).is_ok_and(|byte| byte.eq_ignore_ascii_case(&b)))
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn normalize_win_start_dir_wide(units: &[u16]) -> Vec<u16> {
    let stripped = strip_verbatim_prefix_wide(units);
    let mut out = Vec::with_capacity(stripped.len() + 1);
    for unit in stripped {
        if unit == 0 {
            continue;
        }
        out.push(if unit == b'/' as u16 {
            b'\\' as u16
        } else {
            unit
        });
    }
    out.push(0);
    out
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn normalize_win_open_target_wide(units: &[u16]) -> Vec<u16> {
    if is_url_wide(units) {
        let mut out = Vec::with_capacity(units.len() + 1);
        for &unit in units {
            if unit != 0 {
                out.push(unit);
            }
        }
        out.push(0);
        return out;
    }
    normalize_win_start_dir_wide(units)
}

#[cfg(test)]
fn strip_verbatim_prefix(path: &str) -> String {
    let units: Vec<u16> = path.encode_utf16().collect();
    decode_wide_slice(&strip_verbatim_prefix_wide(&units))
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn build_filter_specs(filter_name: &str, exts: &[&str]) -> Vec<(String, String)> {
    let cleaned = clean_extensions(exts);
    if cleaned.is_empty() {
        vec![("All Files (*.*)".to_owned(), "*.*".to_owned())]
    } else {
        let joined = cleaned
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(";");
        vec![
            (format!("{filter_name} ({joined})"), joined),
            ("All Files (*.*)".to_owned(), "*.*".to_owned()),
        ]
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn clean_default_extension(ext: &str) -> Option<String> {
    clean_extensions(&[ext]).into_iter().next()
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn succeeded(hr: i32) -> bool {
    hr >= 0
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn is_dialog_cancelled(hr: i32) -> bool {
    hr == HRESULT_ERROR_CANCELLED
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn com_init_needs_uninit(hr: i32) -> bool {
    hr == S_OK || hr == S_FALSE
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn com_init_changed_mode(hr: i32) -> bool {
    hr == RPC_E_CHANGED_MODE
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn message_box_flags(kind: DialogKind) -> u32 {
    let icon = match kind {
        DialogKind::Warning => MB_ICONWARNING,
        DialogKind::Error => MB_ICONERROR,
    };
    MB_OK | MB_SETFOREGROUND | icon
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn shell_execute_result(code: isize, path: &Path) -> Result<(), String> {
    if code > 32 {
        Ok(())
    } else {
        Err(format!(
            "Cannot open {}: ShellExecuteW failed (code {code})",
            path.display()
        ))
    }
}

#[cfg(target_os = "windows")]
mod native {
    use super::ffi_types::*;
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> Hresult;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> Hresult;
        fn CoTaskMemFree(pv: *mut c_void);
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHCreateItemFromParsingName(
            psz_path: *const u16,
            pbc: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> Hresult;
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> *mut c_void;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut c_void,
            lp_text: *const u16,
            lp_caption: *const u16,
            u_type: u32,
        ) -> i32;
    }

    struct ComStaGuard;

    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            // SAFETY: only constructed after CoInitializeEx returned S_OK or S_FALSE on this thread.
            unsafe { CoUninitialize() };
        }
    }

    fn with_com_sta<T: Send>(f: impl FnOnce() -> T + Send) -> Option<T> {
        // SAFETY: null pv_reserved and valid STA flags per CoInitializeEx contract.
        let hr = unsafe {
            CoInitializeEx(
                ptr::null_mut(),
                COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
            )
        };
        if com_init_needs_uninit(hr) {
            let _guard = ComStaGuard;
            Some(f())
        } else if com_init_changed_mode(hr) {
            // Shell common item dialogs require an STA thread; bounce off an MTA caller thread.
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        // SAFETY: fresh worker thread has no COM apartment initialized yet.
                        let thread_hr = unsafe {
                            CoInitializeEx(
                                ptr::null_mut(),
                                COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
                            )
                        };
                        if !com_init_needs_uninit(thread_hr) {
                            return None;
                        }
                        let _guard = ComStaGuard;
                        Some(f())
                    })
                    .join()
                    .ok()
                    .flatten()
            })
        } else {
            None
        }
    }

    /// # Safety
    /// Implementors must represent a valid Win32 COM interface whose vtable starts with `IUnknown`.
    unsafe trait ComInterface: Sized {
        unsafe fn release(ptr: *mut Self);
    }

    unsafe impl ComInterface for IShellItem {
        unsafe fn release(ptr: *mut Self) {
            // SAFETY: `ptr` is a valid non-null COM object whose vtable starts with IUnknown.
            unsafe { ((*(*ptr).lp_vtbl).unknown.release)(ptr.cast()) };
        }
    }

    unsafe impl ComInterface for IShellItemArray {
        unsafe fn release(ptr: *mut Self) {
            // SAFETY: `ptr` is a valid non-null COM object whose vtable starts with IUnknown.
            unsafe { ((*(*ptr).lp_vtbl).unknown.release)(ptr.cast()) };
        }
    }

    unsafe impl ComInterface for IFileOpenDialog {
        unsafe fn release(ptr: *mut Self) {
            // SAFETY: `ptr` is a valid non-null COM object whose vtable starts with IUnknown.
            unsafe { ((*(*ptr).lp_vtbl).dialog.unknown.release)(ptr.cast()) };
        }
    }

    unsafe impl ComInterface for IFileSaveDialog {
        unsafe fn release(ptr: *mut Self) {
            // SAFETY: `ptr` is a valid non-null COM object whose vtable starts with IUnknown.
            unsafe { ((*(*ptr).lp_vtbl).dialog.unknown.release)(ptr.cast()) };
        }
    }

    struct ComPtr<T: ComInterface>(NonNull<T>);

    impl<T: ComInterface> ComPtr<T> {
        fn from_raw(ptr: *mut T) -> Option<Self> {
            NonNull::new(ptr).map(Self)
        }

        fn as_ptr(&self) -> *mut T {
            self.0.as_ptr()
        }
    }

    impl<T: ComInterface> Drop for ComPtr<T> {
        fn drop(&mut self) {
            // SAFETY: `ComPtr` owns one COM reference count on `self.0`.
            unsafe { T::release(self.0.as_ptr()) };
        }
    }

    struct CoTaskMemWide(NonNull<u16>);

    impl CoTaskMemWide {
        fn from_raw(ptr: *mut u16) -> Option<Self> {
            NonNull::new(ptr).map(Self)
        }

        fn to_path_buf(&self) -> Option<PathBuf> {
            let start = self.0.as_ptr();
            let mut len = 0usize;
            // SAFETY: COM GetDisplayName returns a NUL-terminated UTF-16 string allocated via CoTaskMemAlloc.
            unsafe {
                while *start.add(len) != 0 {
                    len += 1;
                }
            }
            if len == 0 {
                return None;
            }
            // SAFETY: `start` is valid for `len` UTF-16 code units before the NUL terminator.
            let slice = unsafe { core::slice::from_raw_parts(start, len) };
            Some(PathBuf::from(OsString::from_wide(slice)))
        }
    }

    impl Drop for CoTaskMemWide {
        fn drop(&mut self) {
            // SAFETY: `self.0` was allocated by COM task memory allocator.
            unsafe { CoTaskMemFree(self.0.as_ptr().cast()) };
        }
    }

    fn create_instance<T: ComInterface>(clsid: &Guid, iid: &Guid) -> Option<ComPtr<T>> {
        let mut raw: *mut c_void = ptr::null_mut();
        // SAFETY: `clsid` and `iid` are valid static GUIDs and `raw` is a valid out-pointer.
        let hr = unsafe {
            CoCreateInstance(clsid, ptr::null_mut(), CLSCTX_INPROC_SERVER, iid, &mut raw)
        };
        if !succeeded(hr) {
            return None;
        }
        ComPtr::from_raw(raw.cast())
    }

    unsafe fn configure_options(dialog: *mut IFileDialog, extra_flags: u32) -> bool {
        let mut options = 0u32;
        // SAFETY: `dialog` is a valid `IFileDialog` pointer and `options` is a valid out-pointer.
        let hr = unsafe { ((*(*dialog).lp_vtbl).get_options)(dialog, &mut options) };
        if !succeeded(hr) {
            return false;
        }
        // SAFETY: `dialog` is a valid `IFileDialog` pointer.
        let hr = unsafe { ((*(*dialog).lp_vtbl).set_options)(dialog, options | extra_flags) };
        succeeded(hr)
    }

    unsafe fn set_title(dialog: *mut IFileDialog, prompt: &str) {
        let title_w = encode_wide_nul(prompt);
        // SAFETY: `dialog` is valid and `title_w` is NUL-terminated for the duration of the call.
        let _ = unsafe { ((*(*dialog).lp_vtbl).set_title)(dialog, title_w.as_ptr()) };
    }

    unsafe fn set_file_types(dialog: *mut IFileDialog, filter_name: &str, exts: &[&str]) {
        let pairs = build_filter_specs(filter_name, exts);
        let wide_buffers: Vec<(Vec<u16>, Vec<u16>)> = pairs
            .iter()
            .map(|(name, spec)| (encode_wide_nul(name), encode_wide_nul(spec)))
            .collect();
        let specs: Vec<ComdlgFilterspec> = wide_buffers
            .iter()
            .map(|(name_w, spec_w)| ComdlgFilterspec {
                psz_name: name_w.as_ptr(),
                psz_spec: spec_w.as_ptr(),
            })
            .collect();
        // SAFETY: `wide_buffers` remains alive until after `set_file_types` returns.
        let hr = unsafe {
            ((*(*dialog).lp_vtbl).set_file_types)(dialog, specs.len() as u32, specs.as_ptr())
        };
        if succeeded(hr) {
            // SAFETY: filter indices are 1-based and `specs` is always non-empty.
            let _ = unsafe { ((*(*dialog).lp_vtbl).set_file_type_index)(dialog, 1) };
        }
    }

    unsafe fn set_initial_folder(dialog: *mut IFileDialog, start_dir: Option<&Path>) {
        let Some(dir) = start_dir.filter(|p| p.is_dir()) else {
            return;
        };
        let resolved = std::fs::canonicalize(dir).unwrap_or_else(|_| {
            if dir.is_absolute() {
                dir.to_path_buf()
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(dir))
                    .unwrap_or_else(|_| dir.to_path_buf())
            }
        });
        let raw_units: Vec<u16> = resolved.as_os_str().encode_wide().collect();
        let dir_w = normalize_win_start_dir_wide(&raw_units);

        let mut raw_item: *mut c_void = ptr::null_mut();
        // SAFETY: `dir_w` is NUL-terminated UTF-16 and `raw_item` is a valid out-pointer.
        let hr = unsafe {
            SHCreateItemFromParsingName(
                dir_w.as_ptr(),
                ptr::null_mut(),
                &IID_ISHELL_ITEM,
                &mut raw_item,
            )
        };
        if !succeeded(hr) {
            return;
        }
        let Some(item) = ComPtr::<IShellItem>::from_raw(raw_item.cast()) else {
            return;
        };
        // SAFETY: `dialog` and `item` are valid COM pointers.
        let _ = unsafe { ((*(*dialog).lp_vtbl).set_folder)(dialog, item.as_ptr()) };
    }

    unsafe fn shell_item_path(item: *mut IShellItem) -> Option<PathBuf> {
        let mut raw_name: *mut u16 = ptr::null_mut();
        // SAFETY: `item` is a valid `IShellItem` and `raw_name` is a valid out-pointer.
        let hr = unsafe {
            ((*(*item).lp_vtbl).get_display_name)(item, SIGDN_FILESYSPATH, &mut raw_name)
        };
        if !succeeded(hr) {
            return None;
        }
        let name = CoTaskMemWide::from_raw(raw_name)?;
        name.to_path_buf()
    }

    unsafe fn get_single_result(dialog: *mut IFileDialog) -> Option<PathBuf> {
        let mut raw_item: *mut IShellItem = ptr::null_mut();
        // SAFETY: `dialog` is a valid `IFileDialog` and `raw_item` is a valid out-pointer.
        let hr = unsafe { ((*(*dialog).lp_vtbl).get_result)(dialog, &mut raw_item) };
        if !succeeded(hr) {
            return None;
        }
        let item = ComPtr::from_raw(raw_item)?;
        // SAFETY: `item` owns a valid `IShellItem`.
        unsafe { shell_item_path(item.as_ptr()) }
    }

    pub fn pick_folder(prompt: &str, start_dir: Option<&Path>) -> Option<PathBuf> {
        with_com_sta(|| {
            let dlg = create_instance::<IFileOpenDialog>(
                &CLSID_FILE_OPEN_DIALOG,
                &IID_IFILE_OPEN_DIALOG,
            )?;
            let base: *mut IFileDialog = dlg.as_ptr().cast();
            // SAFETY: `IFileOpenDialog` inherits `IFileDialog` at offset 0.
            unsafe {
                if !configure_options(
                    base,
                    FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR,
                ) {
                    return None;
                }
                set_title(base, prompt);
                set_initial_folder(base, start_dir);
                let hr = ((*(*base).lp_vtbl).show)(base, ptr::null_mut());
                if !succeeded(hr) || is_dialog_cancelled(hr) {
                    return None;
                }
                get_single_result(base)
            }
        })
        .flatten()
    }

    pub fn pick_open_file_multi_ext(
        prompt: &str,
        start_dir: Option<&Path>,
        filter_name: &str,
        exts: &[&str],
    ) -> Option<PathBuf> {
        with_com_sta(|| {
            let dlg = create_instance::<IFileOpenDialog>(
                &CLSID_FILE_OPEN_DIALOG,
                &IID_IFILE_OPEN_DIALOG,
            )?;
            let base: *mut IFileDialog = dlg.as_ptr().cast();
            // SAFETY: `IFileOpenDialog` inherits `IFileDialog` at offset 0.
            unsafe {
                if !configure_options(
                    base,
                    FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR,
                ) {
                    return None;
                }
                set_title(base, prompt);
                set_file_types(base, filter_name, exts);
                set_initial_folder(base, start_dir);
                let hr = ((*(*base).lp_vtbl).show)(base, ptr::null_mut());
                if !succeeded(hr) || is_dialog_cancelled(hr) {
                    return None;
                }
                get_single_result(base)
            }
        })
        .flatten()
    }

    pub fn pick_open_files(
        prompt: &str,
        start_dir: Option<&Path>,
        filter_name: &str,
        exts: &[&str],
    ) -> Vec<PathBuf> {
        with_com_sta(|| {
            let Some(dlg) =
                create_instance::<IFileOpenDialog>(&CLSID_FILE_OPEN_DIALOG, &IID_IFILE_OPEN_DIALOG)
            else {
                return Vec::new();
            };
            let base: *mut IFileDialog = dlg.as_ptr().cast();
            // SAFETY: `IFileOpenDialog` inherits `IFileDialog` at offset 0.
            unsafe {
                if !configure_options(
                    base,
                    FOS_ALLOWMULTISELECT
                        | FOS_FORCEFILESYSTEM
                        | FOS_FILEMUSTEXIST
                        | FOS_PATHMUSTEXIST
                        | FOS_NOCHANGEDIR,
                ) {
                    return Vec::new();
                }
                set_title(base, prompt);
                set_file_types(base, filter_name, exts);
                set_initial_folder(base, start_dir);
                let hr = ((*(*base).lp_vtbl).show)(base, ptr::null_mut());
                if !succeeded(hr) || is_dialog_cancelled(hr) {
                    return Vec::new();
                }
                let mut raw_array: *mut IShellItemArray = ptr::null_mut();
                let hr = ((*(*dlg.as_ptr()).lp_vtbl).get_results)(dlg.as_ptr(), &mut raw_array);
                if !succeeded(hr) {
                    return Vec::new();
                }
                let Some(array) = ComPtr::from_raw(raw_array) else {
                    return Vec::new();
                };
                let mut count = 0u32;
                let hr = ((*(*array.as_ptr()).lp_vtbl).get_count)(array.as_ptr(), &mut count);
                if !succeeded(hr) {
                    return Vec::new();
                }
                let mut paths = Vec::with_capacity(count as usize);
                for index in 0..count {
                    let mut raw_item: *mut IShellItem = ptr::null_mut();
                    let hr = ((*(*array.as_ptr()).lp_vtbl).get_item_at)(
                        array.as_ptr(),
                        index,
                        &mut raw_item,
                    );
                    if succeeded(hr)
                        && let Some(item) = ComPtr::from_raw(raw_item)
                        && let Some(path) = shell_item_path(item.as_ptr())
                    {
                        paths.push(path);
                    }
                }
                paths
            }
        })
        .unwrap_or_default()
    }

    pub fn pick_save_file(
        prompt: &str,
        start_dir: Option<&Path>,
        default_name: &str,
        filter_name: &str,
        ext: &str,
    ) -> Option<PathBuf> {
        with_com_sta(|| {
            let dlg = create_instance::<IFileSaveDialog>(
                &CLSID_FILE_SAVE_DIALOG,
                &IID_IFILE_SAVE_DIALOG,
            )?;
            let base: *mut IFileDialog = dlg.as_ptr().cast();
            // SAFETY: `IFileSaveDialog` inherits `IFileDialog` at offset 0.
            unsafe {
                if !configure_options(
                    base,
                    FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR,
                ) {
                    return None;
                }
                set_title(base, prompt);
                if !default_name.is_empty() {
                    let name_w = encode_wide_nul(default_name);
                    let _ = ((*(*base).lp_vtbl).set_file_name)(base, name_w.as_ptr());
                }
                if let Some(clean_ext) = clean_default_extension(ext) {
                    let ext_w = encode_wide_nul(&clean_ext);
                    let _ = ((*(*base).lp_vtbl).set_default_extension)(base, ext_w.as_ptr());
                }
                set_file_types(base, filter_name, &[ext]);
                set_initial_folder(base, start_dir);
                let hr = ((*(*base).lp_vtbl).show)(base, ptr::null_mut());
                if !succeeded(hr) || is_dialog_cancelled(hr) {
                    return None;
                }
                get_single_result(base)
            }
        })
        .flatten()
    }

    pub fn show_message_dialog(title: &str, message: &str, kind: DialogKind) {
        let title_w = encode_wide_nul(&sanitize_dialog_text(title));
        let message_w = encode_wide_nul(&sanitize_dialog_text(message));
        let flags = message_box_flags(kind);
        // SAFETY: `message_w` and `title_w` are NUL-terminated UTF-16 buffers.
        let _ =
            unsafe { MessageBoxW(ptr::null_mut(), message_w.as_ptr(), title_w.as_ptr(), flags) };
    }

    pub fn open_in_os(path: &Path) -> Result<(), String> {
        let raw_units: Vec<u16> = path.as_os_str().encode_wide().collect();
        let target_w = normalize_win_open_target_wide(&raw_units);
        let verb_w = encode_wide_nul("open");
        let Some(code) = with_com_sta(|| {
            // SAFETY: `verb_w` and `target_w` are NUL-terminated UTF-16 buffers.
            unsafe {
                ShellExecuteW(
                    ptr::null_mut(),
                    verb_w.as_ptr(),
                    target_w.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    SW_SHOWNORMAL,
                ) as isize
            }
        }) else {
            return Err(format!(
                "Cannot open {}: COM initialization failed",
                path.display()
            ));
        };
        shell_execute_result(code, path)
    }
}

#[cfg(target_os = "windows")]
pub(crate) use native::{
    open_in_os, pick_folder, pick_open_file_multi_ext, pick_open_files, pick_save_file,
    show_message_dialog,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_wide_nul_handles_ascii_unicode_and_strips_embedded_nuls() {
        assert_eq!(encode_wide_nul(""), vec![0]);
        assert_eq!(encode_wide_nul("ok"), vec![b'o' as u16, b'k' as u16, 0]);
        let encoded = encode_wide_nul("a\0b\u{1F525}c\0");
        assert_eq!(encoded.last(), Some(&0));
        assert!(!encoded[..encoded.len() - 1].contains(&0));
        assert_eq!(decode_wide_slice(&encoded), "ab\u{1F525}c");
    }

    #[test]
    fn decode_wide_slice_stops_at_first_nul() {
        let buf = [b'h' as u16, b'i' as u16, 0, b'x' as u16];
        assert_eq!(decode_wide_slice(&buf), "hi");
        assert_eq!(decode_wide_slice(&[b'a' as u16, b'b' as u16]), "ab");
    }

    #[test]
    fn verbatim_prefix_stripping_handles_drive_unc_and_regular_paths() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\Myth II\tags"),
            r"C:\Myth II\tags"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\fileserver\share\Myth II"),
            r"\\fileserver\share\Myth II"
        );
        assert_eq!(strip_verbatim_prefix(r"\\?\unc\host\dir"), r"\\host\dir");
        assert_eq!(
            strip_verbatim_prefix(r"C:\Myth II\tags"),
            r"C:\Myth II\tags"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\server\share\dir"),
            r"\\server\share\dir"
        );
    }

    #[test]
    fn filter_specs_format_single_multi_and_empty_extensions() {
        assert_eq!(
            build_filter_specs("Mod Archives", &[".ZIP", " tag ", "", ".gor", "zip"]),
            vec![
                (
                    "Mod Archives (*.zip;*.tag;*.gor)".to_owned(),
                    "*.zip;*.tag;*.gor".to_owned(),
                ),
                ("All Files (*.*)".to_owned(), "*.*".to_owned()),
            ]
        );
        assert_eq!(
            build_filter_specs("Images", &["png", "jpg", "jpeg"]),
            vec![
                (
                    "Images (*.png;*.jpg;*.jpeg)".to_owned(),
                    "*.png;*.jpg;*.jpeg".to_owned(),
                ),
                ("All Files (*.*)".to_owned(), "*.*".to_owned()),
            ]
        );
        assert_eq!(
            build_filter_specs("Mod Archives", &[]),
            vec![("All Files (*.*)".to_owned(), "*.*".to_owned())]
        );
        assert_eq!(
            clean_default_extension(" .M2REC "),
            Some("m2rec".to_owned())
        );
        assert_eq!(clean_default_extension("..."), None);
    }

    #[test]
    fn hresult_and_com_init_helpers_classify_expected_codes() {
        assert!(succeeded(S_OK));
        assert!(succeeded(S_FALSE));
        assert!(!succeeded(RPC_E_CHANGED_MODE));
        assert!(!succeeded(HRESULT_ERROR_CANCELLED));

        assert!(is_dialog_cancelled(HRESULT_ERROR_CANCELLED));
        assert!(!is_dialog_cancelled(S_OK));
        assert!(!is_dialog_cancelled(RPC_E_CHANGED_MODE));

        assert!(com_init_needs_uninit(S_OK));
        assert!(com_init_needs_uninit(S_FALSE));
        assert!(!com_init_needs_uninit(RPC_E_CHANGED_MODE));
        assert!(com_init_changed_mode(RPC_E_CHANGED_MODE));
        assert!(!com_init_changed_mode(S_OK));
    }

    #[test]
    fn message_box_flags_select_expected_icon_and_foreground() {
        assert_eq!(
            message_box_flags(DialogKind::Warning),
            MB_OK | MB_SETFOREGROUND | MB_ICONWARNING
        );
        assert_eq!(
            message_box_flags(DialogKind::Error),
            MB_OK | MB_SETFOREGROUND | MB_ICONERROR
        );
    }

    #[test]
    fn shell_execute_result_uses_win32_32_threshold() {
        let p = Path::new("https://example.com");
        assert!(shell_execute_result(33, p).is_ok());
        assert!(shell_execute_result(42, p).is_ok());
        let err32 = shell_execute_result(32, p).unwrap_err();
        assert_eq!(
            err32,
            "Cannot open https://example.com: ShellExecuteW failed (code 32)"
        );
        let err2 = shell_execute_result(2, Path::new(r"C:\missing")).unwrap_err();
        assert_eq!(
            err2,
            r"Cannot open C:\missing: ShellExecuteW failed (code 2)"
        );
        assert!(shell_execute_result(0, p).is_err());
        assert!(shell_execute_result(-1, p).is_err());
    }
}
