use std::ffi::c_void;
use std::mem;
use std::ptr;
use std::sync::OnceLock;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};

use crate::shell::to_wide_null;

const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;
const DROPEFFECT_LINK: u32 = 4;

/// `IID_IDataObject` = `{0000010E-0000-0000-C000-000000000046}`.
const IID_IDATAOBJECT: GUID = GUID {
    data1: 0x0000_010E,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

type IlCreateFromPathWFn = unsafe extern "system" fn(*const u16) -> *mut c_void;
type IlFindLastIdFn = unsafe extern "system" fn(*const c_void) -> *const c_void;
type IlCloneFn = unsafe extern "system" fn(*const c_void) -> *mut c_void;
type IlRemoveLastIdFn = unsafe extern "system" fn(*mut c_void) -> i32;
type IlFreeFn = unsafe extern "system" fn(*mut c_void);
type ShCreateDataObjectFn = unsafe extern "system" fn(
    *const c_void,
    u32,
    *const *const c_void,
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> i32;
type ShDoDragDropFn =
    unsafe extern "system" fn(HWND, *mut c_void, *mut c_void, u32, *mut u32) -> i32;

struct ShellDragApi {
    il_create_from_path: IlCreateFromPathWFn,
    il_find_last_id: IlFindLastIdFn,
    il_clone: IlCloneFn,
    il_remove_last_id: IlRemoveLastIdFn,
    il_free: IlFreeFn,
    sh_create_data_object: ShCreateDataObjectFn,
    sh_do_drag_drop: ShDoDragDropFn,
}

static SHELL_DRAG: OnceLock<Option<ShellDragApi>> = OnceLock::new();

fn shell_drag_api() -> Option<&'static ShellDragApi> {
    SHELL_DRAG
        .get_or_init(|| {
            let dll = to_wide_null("shell32.dll");
            // SAFETY: Loading standard Windows `shell32.dll` once for process lifetime.
            let module = unsafe { LoadLibraryW(dll.as_ptr()) };
            if module.is_null() {
                return None;
            }
            macro_rules! load_sym {
                ($name:literal, $ty:ty) => {{
                    // SAFETY: `module` is valid and symbol name is null-terminated ASCII.
                    let raw = unsafe { GetProcAddress(module, $name.as_ptr()) }?;
                    // SAFETY: Function pointer matches documented `shell32.dll` export signature.
                    unsafe { mem::transmute::<_, $ty>(raw) }
                }};
            }

            Some(ShellDragApi {
                il_create_from_path: load_sym!(b"ILCreateFromPathW\0", IlCreateFromPathWFn),
                il_find_last_id: load_sym!(b"ILFindLastID\0", IlFindLastIdFn),
                il_clone: load_sym!(b"ILClone\0", IlCloneFn),
                il_remove_last_id: load_sym!(b"ILRemoveLastID\0", IlRemoveLastIdFn),
                il_free: load_sym!(b"ILFree\0", IlFreeFn),
                sh_create_data_object: load_sym!(b"SHCreateDataObject\0", ShCreateDataObjectFn),
                sh_do_drag_drop: load_sym!(b"SHDoDragDrop\0", ShDoDragDropFn),
            })
        })
        .as_ref()
}

/// RAII guard initializing OLE on the UI thread (required for `SHDoDragDrop`).
pub struct OleGuard {
    initialized: bool,
}

impl OleGuard {
    pub fn init() -> Self {
        // SAFETY: Initializing OLE once on the main UI thread.
        let hr = unsafe { OleInitialize(ptr::null()) };
        Self {
            initialized: hr >= 0,
        }
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: Balanced with `OleInitialize` on the same UI thread.
            unsafe {
                OleUninitialize();
            }
        }
    }
}

/// Starts a native Windows Shell drag-and-drop operation for one or more `paths` (works with
/// Explorer, Desktop, Zalo, browsers, and any `CF_HDROP` / Shell `IDataObject` drop target).
pub fn start_files_drag(hwnd: HWND, paths: &[String]) {
    let Some(api) = shell_drag_api() else {
        return;
    };
    if paths.is_empty() {
        return;
    }

    // SAFETY: Building PIDLs, creating the native Shell `IDataObject`, running `SHDoDragDrop`,
    // and releasing all COM and PIDL resources before returning.
    unsafe {
        if paths.len() == 1 {
            let wide = to_wide_null(&paths[0]);
            let abs_pidl = (api.il_create_from_path)(wide.as_ptr());
            if abs_pidl.is_null() {
                return;
            }
            let child_ptr = (api.il_find_last_id)(abs_pidl);
            if child_ptr.is_null() {
                (api.il_free)(abs_pidl);
                return;
            }
            let child_clone = (api.il_clone)(child_ptr);
            if child_clone.is_null() {
                (api.il_free)(abs_pidl);
                return;
            }

            (api.il_remove_last_id)(abs_pidl);
            let child_arr: [*const c_void; 1] = [child_clone as *const c_void];
            let mut data_obj: *mut c_void = ptr::null_mut();
            let hr = (api.sh_create_data_object)(
                abs_pidl as *const c_void,
                1,
                child_arr.as_ptr(),
                ptr::null_mut(),
                &IID_IDATAOBJECT,
                &mut data_obj,
            );
            if hr >= 0 && !data_obj.is_null() {
                let mut effect: u32 = 0;
                (api.sh_do_drag_drop)(
                    hwnd,
                    data_obj,
                    ptr::null_mut(),
                    DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                    &mut effect,
                );
                let vtbl = *(data_obj as *const *const usize);
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    mem::transmute(*vtbl.add(2));
                release(data_obj);
            }
            (api.il_free)(child_clone);
            (api.il_free)(abs_pidl);
        } else {
            // Multi-file drag across any folders/drives: pass empty Desktop root PIDL + full PIDLs.
            let mut pidls: Vec<*mut c_void> = Vec::with_capacity(paths.len());
            for p in paths {
                let wide = to_wide_null(p);
                let pidl = (api.il_create_from_path)(wide.as_ptr());
                if !pidl.is_null() {
                    pidls.push(pidl);
                }
            }
            if !pidls.is_empty() {
                let desktop_pidl: u16 = 0; // Empty ITEMIDLIST = Desktop root
                let mut data_obj: *mut c_void = ptr::null_mut();
                let hr = (api.sh_create_data_object)(
                    ptr::addr_of!(desktop_pidl).cast::<c_void>(),
                    pidls.len() as u32,
                    pidls.as_ptr().cast::<*const c_void>(),
                    ptr::null_mut(),
                    &IID_IDATAOBJECT,
                    &mut data_obj,
                );
                if hr >= 0 && !data_obj.is_null() {
                    let mut effect: u32 = 0;
                    (api.sh_do_drag_drop)(
                        hwnd,
                        data_obj,
                        ptr::null_mut(),
                        DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                        &mut effect,
                    );
                    let vtbl = *(data_obj as *const *const usize);
                    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                        mem::transmute(*vtbl.add(2));
                    release(data_obj);
                }
                for pidl in pidls {
                    (api.il_free)(pidl);
                }
            }
        }
    }
}
