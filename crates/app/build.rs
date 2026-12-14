//! Configures MSVC linker delay-loading for non-startup Windows DLLs
//! (signature verification, Restart Manager, PDH counters, version info, IP helper,
//! PSAPI, common dialogs, and ICU), keeping D3D11/DXGI/DirectWrite/OLE eager so the
//! Windows kernel loader prefetches graphics & text libraries in parallel before `main()`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    const DELAY_LOAD_DLLS: &[&str] = &[
        "wintrust.dll",
        "crypt32.dll",
        "rstrtmgr.dll",
        "pdh.dll",
        "version.dll",
        "iphlpapi.dll",
        "psapi.dll",
        "comctl32.dll",
        "icuuc.dll",
        "shell32.dll",
        "oleaut32.dll",
    ];

    println!("cargo:rustc-link-arg-bin=rustmgr=delayimp.lib");
    for dll in DELAY_LOAD_DLLS {
        println!("cargo:rustc-link-arg-bin=rustmgr=/DELAYLOAD:{dll}");
    }
}
