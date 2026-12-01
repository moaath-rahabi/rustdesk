use super::{publish, Bundle, HEADER_SIZE, MAX_BUNDLE};
use crate::platform::{is_installed, windows as platform};
use hbb_common::{bail, log, uuid::Uuid, ResultType};
use sha2::{Digest, Sha256};
use std::{io, mem, ptr};
use winapi::um::{memoryapi::ReadProcessMemory, processthreadsapi::GetCurrentProcess};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{
            CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, ERROR_CANCELLED, HANDLE,
            HLOCAL, INVALID_HANDLE_VALUE,
        },
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        System::Memory::{
            CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP,
            FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
        },
    },
};

const APPLY_COMMAND: &str = "--apply-local-privacy-appearance";

pub(super) fn apply_access() -> &'static str {
    if !is_installed() {
        return "direct";
    }
    match platform::is_elevated(None) {
        Ok(true) => "direct",
        Ok(false) if platform::is_cur_exe_the_installed() => "administrator",
        _ => "unavailable",
    }
}

struct Mapping(HANDLE);

impl Drop for Mapping {
    fn drop(&mut self) {
        hbb_common::allow_err!(unsafe { CloseHandle(self.0) });
    }
}

struct View(MEMORY_MAPPED_VIEW_ADDRESS);

impl View {
    fn open(mapping: &Mapping, access: FILE_MAP, len: usize) -> ResultType<Self> {
        let view = unsafe { MapViewOfFile(mapping.0, access, 0, 0, len) };
        if view.Value.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self(view))
    }
}

impl Drop for View {
    fn drop(&mut self) {
        hbb_common::allow_err!(unsafe { UnmapViewOfFile(self.0) });
    }
}

fn mapping_name(id: Uuid) -> Vec<u16> {
    format!("Local\\RustDesk-privacy-appearance-{id}")
        .encode_utf16()
        .chain(Some(0))
        .collect()
}

fn stage(bytes: &[u8], id: Uuid) -> ResultType<Mapping> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let name = mapping_name(id);
    let mapping = unsafe {
        // The caller owns the staging mapping. An elevated administrator can only read it.
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:P(A;;GA;;;OW)(A;;GR;;;BA)"),
            1,
            &mut descriptor,
            None,
        )?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            ..Default::default()
        };
        let opened = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            Some(&attrs),
            PAGE_READWRITE,
            0,
            bytes.len() as u32,
            PCWSTR(name.as_ptr()),
        );
        let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
        if !LocalFree(Some(HLOCAL(descriptor.0))).0.is_null() {
            log::warn!("Failed to release appearance mapping security descriptor");
        }
        let mapping = Mapping(opened?);
        if already_exists {
            bail!("The privacy appearance request already exists");
        }
        mapping
    };
    let view = View::open(&mapping, FILE_MAP_WRITE, bytes.len())?;
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), view.0.Value.cast(), bytes.len()) };
    Ok(mapping)
}

fn read_staged(id: Uuid, len: usize, digest: &str) -> ResultType<Bundle> {
    if !(HEADER_SIZE..=MAX_BUNDLE).contains(&len)
        || digest.len() != 64
        || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        bail!("Invalid privacy appearance request");
    }
    let name = mapping_name(id);
    let mapping =
        Mapping(unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(name.as_ptr()))? });
    let view = View::open(&mapping, FILE_MAP_READ, len)?;
    let mut bytes = vec![0u8; len];
    // Copy the untrusted shared memory into private storage before hashing or parsing it.
    if unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            view.0.Value.cast(),
            bytes.as_mut_ptr().cast(),
            len,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    if format!("{:x}", Sha256::digest(&bytes)) != digest {
        bail!("The staged privacy appearance has changed");
    }
    Bundle::decode(&bytes)
}

pub(super) fn publish_as_admin(bundle: &Bundle) -> ResultType<()> {
    let mut bytes = Vec::new();
    bundle.encode(&mut bytes)?;
    let id = Uuid::new_v4();
    let _mapping = stage(&bytes, id)?;
    let arguments = format!(
        "{APPLY_COMMAND} {id} {} {:x}",
        bytes.len(),
        Sha256::digest(&bytes),
    );
    drop(bytes);
    let process = match platform::installer_shell::launch_elevated(
        &std::env::current_exe()?,
        &arguments,
        false,
    ) {
        Ok(process) => process,
        Err(error)
            if error
                .downcast_ref::<windows::core::Error>()
                .map(|error| error.code() == ERROR_CANCELLED.to_hresult())
                .unwrap_or(false) =>
        {
            bail!("Windows administrator approval was canceled")
        }
        Err(error) => return Err(error),
    };
    if process.wait()? != 0 {
        bail!("Windows could not save the privacy appearance");
    }
    Ok(())
}

pub(crate) fn run_apply_command() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(APPLY_COMMAND) {
        return;
    }
    let result = (|| -> ResultType<()> {
        if !is_installed() || !platform::is_cur_exe_the_installed() || !platform::is_elevated(None)?
        {
            bail!("Privacy appearance requires the elevated installed copy");
        }
        let (Some(id), Some(len), Some(digest), None) =
            (args.next(), args.next(), args.next(), args.next())
        else {
            bail!("Invalid privacy appearance command");
        };
        let bundle = read_staged(id.parse()?, len.parse()?, &digest)?;
        publish(&bundle)?;
        super::super::win_topmost_window::reload_appearance();
        Ok(())
    })();
    // The Windows GUI runner returns success for any early core exit.
    std::process::exit(if result.is_ok() { 0 } else { 1 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevated_handoff_reads_only_the_matching_appearance_snapshot() {
        let mut bytes = Vec::new();
        let mut bundle = Bundle::default();
        bundle.appearance.title = "Draft".into();
        bundle.encode(&mut bytes).unwrap();
        let id = Uuid::new_v4();
        let _mapping = stage(&bytes, id).unwrap();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let saved = read_staged(id, bytes.len(), &digest).unwrap();
        assert_eq!(saved.appearance.title, "Draft");
        assert!(read_staged(id, bytes.len(), &"0".repeat(64)).is_err());
        assert!(read_staged(id, MAX_BUNDLE + 1, &digest).is_err());
    }
}
