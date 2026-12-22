//! `lumen build --icon` gives the executable an icon that Windows finds,
//! without a resource compiler (TOOL-11).
#![cfg(windows)]

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
    fn FindResourceW(module: *mut c_void, name: usize, kind: usize) -> *mut c_void;
    fn LoadResource(module: *mut c_void, resource: *mut c_void) -> *mut c_void;
    fn LockResource(data: *mut c_void) -> *const u8;
    fn SizeofResource(module: *mut c_void, resource: *mut c_void) -> u32;
}

#[link(name = "shell32")]
extern "system" {
    fn ExtractIconExW(
        file: *const u16,
        index: i32,
        large: *mut c_void,
        small: *mut c_void,
        count: u32,
    ) -> u32;
}

const RT_ICON: usize = 3;

/// The content of resource `id`, as Windows reads it from `exe`.
fn resource(exe: &Path, kind: usize, id: usize) -> Option<Vec<u8>> {
    const LOAD_LIBRARY_AS_DATAFILE: u32 = 2;
    let name: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the module stays loaded until the bytes are copied.
    unsafe {
        let module = LoadLibraryExW(
            name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_AS_DATAFILE,
        );
        assert!(!module.is_null(), "cannot open {}", exe.display());
        let found = FindResourceW(module, id, kind);
        let bytes = (!found.is_null()).then(|| {
            let data = LockResource(LoadResource(module, found));
            std::slice::from_raw_parts(data, SizeofResource(module, found) as usize).to_vec()
        });
        FreeLibrary(module);
        bytes
    }
}

/// An icon with two images. Windows does not decode them to count or load them.
fn two_images() -> (Vec<u8>, [Vec<u8>; 2]) {
    let images = [vec![0xAB; 1001], vec![0xCD; 77]];
    let mut ico = vec![0, 0, 1, 0, 2, 0];
    let mut at = 6 + 16 * 2;
    for (side, image) in [16u8, 32].iter().zip(&images) {
        ico.extend([*side, *side, 0, 0, 1, 0, 32, 0]);
        ico.extend((image.len() as u32).to_le_bytes());
        ico.extend((at as u32).to_le_bytes());
        at += image.len();
    }
    images.iter().for_each(|i| ico.extend(i));
    (ico, images)
}

#[test]
fn windows_finds_the_icon_of_a_built_program() {
    let dir = std::env::temp_dir().join(format!("lumen_icon_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (ico, images) = two_images();
    std::fs::write(dir.join("app.ico"), ico).unwrap();
    std::fs::write(dir.join("app.lm"), "print(\"runs\")\n").unwrap();
    let gcc = Command::new("gcc").arg("--version").output().is_ok();
    let llvm = lumenc::llvm::find_clang().is_some() && lumenc::llvm::find_lld().is_some();
    for (backend, available) in [("asm", gcc), ("llvm", llvm)] {
        if !available {
            eprintln!("SKIP windows_icon on {backend}: toolchain not found");
            continue;
        }
        let exe = dir.join(format!("{backend}.exe"));
        let built = Command::new(env!("CARGO_BIN_EXE_lumen"))
            .args([
                "build",
                "--backend",
                backend,
                "app.lm",
                "--icon",
                "app.ico",
                "-o",
            ])
            .arg(&exe)
            // A resource compiler must not be needed.
            .env("LUMEN_WINDRES", dir.join("no_such_tool.exe"))
            .current_dir(&dir)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&built.stderr);
        assert!(
            built.status.success() && !err.contains("warning"),
            "{backend}: {err}"
        );
        assert!(
            !dir.join(format!("{backend}_icon.o")).exists(),
            "{backend} left its object"
        );
        for (i, image) in images.iter().enumerate() {
            assert_eq!(
                resource(&exe, RT_ICON, i + 1).as_ref(),
                Some(image),
                "{backend} image {i}"
            );
        }
        let name: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: index -1 with null outputs only counts the icons.
        let count = unsafe {
            ExtractIconExW(
                name.as_ptr(),
                -1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(count, 1, "{backend}");
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "runs",
            "{backend}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
