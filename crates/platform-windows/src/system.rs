//! Descripción del equipo (CPU, memoria, Windows y GPU) para Twitch Enhanced
//! Broadcasting, que decide las calidades según lo que hay.

use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIDevice, IDXGIFactory1};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::{
    GetLogicalProcessorInformation, GlobalMemoryStatusEx, MEMORYSTATUSEX, RelationProcessorCore,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION,
};
use windows::core::{HSTRING, Interface};

#[derive(Clone, Debug, Default)]
pub struct SystemInfo {
    pub cpu_name: String,
    pub physical_cores: u32,
    pub logical_cores: u32,
    pub memory_total: u64,
    pub memory_free: u64,
    /// p. ej. «Windows 11 Pro».
    pub os_name: String,
    /// p. ej. «23H2».
    pub os_release: String,
    pub os_build: u32,
    /// Revisión de la compilación (UBR).
    pub os_revision: u32,
    pub os_major: u32,
    pub os_minor: u32,
    pub gpus: Vec<GpuInfo>,
}

#[derive(Clone, Debug, Default)]
pub struct GpuInfo {
    pub model: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_video_memory: u64,
    pub shared_system_memory: u64,
    /// p. ej. «31.0.15.3623».
    pub driver_version: Option<String>,
}

const CPU_KEY: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
const OS_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

pub fn info() -> SystemInfo {
    let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `memory` es un MEMORYSTATUSEX con su tamaño puesto.
    let have_memory = unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok();
    let logical = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
    SystemInfo {
        cpu_name: registry_string(CPU_KEY, "ProcessorNameString").map(|s| s.trim().to_string()).unwrap_or_default(),
        physical_cores: physical_cores().unwrap_or(logical),
        logical_cores: logical,
        memory_total: if have_memory { memory.ullTotalPhys } else { 0 },
        memory_free: if have_memory { memory.ullAvailPhys } else { 0 },
        os_name: registry_string(OS_KEY, "ProductName").unwrap_or_else(|| "Windows".into()),
        os_release: registry_string(OS_KEY, "DisplayVersion").unwrap_or_default(),
        os_build: registry_string(OS_KEY, "CurrentBuildNumber").and_then(|b| b.trim().parse().ok()).unwrap_or(0),
        os_revision: registry_dword(OS_KEY, "UBR").unwrap_or(0),
        os_major: registry_dword(OS_KEY, "CurrentMajorVersionNumber").unwrap_or(10),
        os_minor: registry_dword(OS_KEY, "CurrentMinorVersionNumber").unwrap_or(0),
        gpus: gpus(),
    }
}

fn physical_cores() -> Option<u32> {
    let mut bytes = 0u32;
    // SAFETY: la primera llamada sólo pide el tamaño necesario.
    let _ = unsafe { GetLogicalProcessorInformation(None, &mut bytes) };
    let count = bytes as usize / size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
    if count == 0 {
        return None;
    }
    let mut buffer = vec![SYSTEM_LOGICAL_PROCESSOR_INFORMATION::default(); count];
    // SAFETY: `buffer` tiene sitio para `bytes` bytes.
    unsafe { GetLogicalProcessorInformation(Some(buffer.as_mut_ptr()), &mut bytes) }.ok()?;
    let filled = (bytes as usize / size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>()).min(count);
    let cores = buffer[..filled].iter().filter(|i| i.Relationship == RelationProcessorCore).count() as u32;
    (cores > 0).then_some(cores)
}

fn gpus() -> Vec<GpuInfo> {
    // SAFETY: crea una fábrica DXGI nueva; las interfaces se sueltan al salir.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return Vec::new() };
    let mut out = Vec::new();
    for index in 0.. {
        // SAFETY: EnumAdapters1 devuelve error al acabarse los adaptadores.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else { break };
        // SAFETY: GetDesc1 sólo lee.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        // SAFETY: CheckInterfaceSupport sólo lee; con IDXGIDevice devuelve la versión del driver.
        let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok().map(|v| {
            let v = v as u64;
            format!("{}.{}.{}.{}", v >> 48, (v >> 32) & 0xffff, (v >> 16) & 0xffff, v & 0xffff)
        });
        out.push(GpuInfo {
            model: String::from_utf16_lossy(&desc.Description[..len]),
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            dedicated_video_memory: desc.DedicatedVideoMemory as u64,
            shared_system_memory: desc.SharedSystemMemory as u64,
            driver_version: driver,
        });
    }
    out
}

fn registry_string(key: &str, value: &str) -> Option<String> {
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let mut bytes = 0u32;
    // SAFETY: primero se pide el tamaño; después se lee en un búfer de ese tamaño.
    unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, &key, &value, RRF_RT_REG_SZ, None, None, Some(&mut bytes)).ok().ok()?;
        let mut buffer = vec![0u16; (bytes as usize).div_ceil(2).max(1)];
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &key,
            &value,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
        let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..len]))
    }
}

fn registry_dword(key: &str, value: &str) -> Option<u32> {
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let mut data = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    // SAFETY: `data` tiene sitio para un DWORD.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &key,
            &value,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
    }
    Some(data)
}
