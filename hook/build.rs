//! Precompiles Prisma HDR HLSL shaders and D3D12 root signature into DXBC blobs at build time
//! via direct Windows `d3dcompiler_47.dll` FFI (zero external Cargo dependencies, preserving `--locked`).

use std::env;
use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::ptr;

const D3DCOMPILE_OPTIMIZATION_LEVEL3: u32 = 1 << 15;

#[repr(C)]
struct D3dShaderMacro {
    name: *const u8,
    definition: *const u8,
}

type D3dCompileFn = unsafe extern "system" fn(
    src_data: *const c_void,
    src_data_size: usize,
    source_name: *const u8,
    defines: *const D3dShaderMacro,
    include: *const c_void,
    entrypoint: *const u8,
    target: *const u8,
    flags1: u32,
    flags2: u32,
    code: *mut *mut c_void,
    error_msgs: *mut *mut c_void,
) -> i32;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}

unsafe fn blob_bytes(blob: *mut c_void) -> Vec<u8> {
    if blob.is_null() {
        return Vec::new();
    }
    let vtbl = *(blob as *const *const usize);
    let get_ptr: unsafe extern "system" fn(*mut c_void) -> *const u8 = std::mem::transmute(*vtbl.add(3));
    let get_size: unsafe extern "system" fn(*mut c_void) -> usize = std::mem::transmute(*vtbl.add(4));
    let ptr = get_ptr(blob);
    let len = get_size(blob);
    if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(ptr, len).to_vec()
    }
}

unsafe fn release_blob(blob: *mut c_void) {
    if !blob.is_null() {
        let vtbl = *(blob as *const *const usize);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
        release(blob);
    }
}

fn extract_hlsl(src: &str) -> &str {
    const BEGIN: &str = "// @PRISMA_HLSL_BEGIN";
    const END: &str = "// @PRISMA_HLSL_END";
    let start = src.find(BEGIN).expect("missing // @PRISMA_HLSL_BEGIN marker in src/hdr.rs") + BEGIN.len();
    let rest = &src[start..];
    let end = rest.find(END).expect("missing // @PRISMA_HLSL_END marker in src/hdr.rs");
    &rest[..end]
}

unsafe fn compile_blob(compile: D3dCompileFn, hlsl: &str, entry: &[u8], target: &[u8], with_scan: bool) -> Vec<u8> {
    let scan_macros = [
        D3dShaderMacro { name: c"SCAN".as_ptr() as *const u8, definition: c"1".as_ptr() as *const u8 },
        D3dShaderMacro { name: ptr::null(), definition: ptr::null() },
    ];
    let defines = if with_scan { scan_macros.as_ptr() } else { ptr::null() };
    let mut code: *mut c_void = ptr::null_mut();
    let mut errs: *mut c_void = ptr::null_mut();
    let hr = compile(
        hlsl.as_ptr() as *const c_void,
        hlsl.len(),
        c"prisma_hdr.hlsl".as_ptr() as *const u8,
        defines,
        ptr::null(),
        entry.as_ptr(),
        target.as_ptr(),
        D3DCOMPILE_OPTIMIZATION_LEVEL3,
        0,
        &mut code,
        &mut errs,
    );
    let err_msg = if !errs.is_null() {
        let msg = String::from_utf8_lossy(&blob_bytes(errs)).into_owned();
        release_blob(errs);
        msg
    } else {
        String::new()
    };
    if hr < 0 || code.is_null() {
        release_blob(code);
        panic!(
            "D3DCompile failed for entry={:?} target={:?} hr=0x{:08X}: {}",
            String::from_utf8_lossy(entry),
            String::from_utf8_lossy(target),
            hr as u32,
            err_msg
        );
    }
    let bytes = blob_bytes(code);
    release_blob(code);
    assert!(
        bytes.len() >= 32 && &bytes[..4] == b"DXBC",
        "invalid DXBC blob for entry={:?} ({} bytes)",
        String::from_utf8_lossy(entry),
        bytes.len()
    );
    bytes
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/hdr.rs");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let hdr_rs = fs::read_to_string(manifest_dir.join("src").join("hdr.rs")).expect("read src/hdr.rs");
    let hlsl = extract_hlsl(&hdr_rs);

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    unsafe {
        let dll = LoadLibraryA(c"d3dcompiler_47.dll".as_ptr() as *const u8);
        assert!(!dll.is_null(), "failed to load d3dcompiler_47.dll at build time");
        let proc = GetProcAddress(dll, c"D3DCompile".as_ptr() as *const u8);
        assert!(!proc.is_null(), "D3DCompile export missing from d3dcompiler_47.dll");
        let compile: D3dCompileFn = std::mem::transmute(proc);

        let jobs: [(&[u8], &[u8], bool, &str); 4] = [
            (b"vs\0", b"vs_5_0\0", false, "hdr_vs.dxbc"),
            (b"ps\0", b"ps_5_0\0", false, "hdr_ps.dxbc"),
            (b"cs\0", b"cs_5_0\0", true, "hdr_cs.dxbc"),
            (b"RS\0", b"rootsig_1_0\0", false, "hdr_rs.dxbc"),
        ];
        for (entry, target, with_scan, file) in jobs {
            let bytes = compile_blob(compile, hlsl, entry, target, with_scan);
            fs::write(out_dir.join(file), &bytes).unwrap_or_else(|e| panic!("write {file}: {e}"));
        }
        FreeLibrary(dll);
    }
}
