// SPDX-License-Identifier: GPL-3.0-only
//! Lists J2534 devices from the registry. Reads only, and loads no driver.
//!
//! A J2534-1 driver registers one subkey per device under
//! `HKLM\SOFTWARE\PassThruSupport.<version>`, with `Name` and `FunctionLibrary`
//! values. The 32-bit view is read, because J2534 drivers register there (AD-11).

use std::io::Write;

pub use opencardev_transports::elm327::{Elm327Port, PortRole};
use opencardev_transports::elm327::{OPENDIAG_USB_PID, OPENDIAG_USB_VID, list_elm327_ports};
/// The one J2534 API version the OpenDIAG transport speaks (OD-5); the identity gate refuses any other.
pub use opencardev_transports::opendiag_fw::API_VERSION;

use crate::confirm::output_failure;
use crate::error::Failure;

/// Lists the OpenDIAG serial ports (USB 1209:D1A6) for `--transport elm327`. Reads the
/// platform's port list only: no port is opened and nothing is written to one. The CLI
/// depends on `opencardev-transports` with its `enumeration` feature for this call.
pub fn list_elm327() -> Result<Vec<Elm327Port>, Failure> {
    Ok(list_elm327_ports()?)
}

/// Prints the OpenDIAG ports. Every line is an OpenDIAG port, because the list comes from
/// `opendiag_ports`, which drops everything without the OpenDIAG VID and PID. The USB
/// interface number is printed so the protocol port (interface 0) is told from the
/// others; a port whose interface the platform did not report is never called the
/// protocol port.
pub fn render_elm327(ports: &[Elm327Port], out: &mut dyn Write) -> Result<(), Failure> {
    let usb_id = format!("{OPENDIAG_USB_VID:04X}:{OPENDIAG_USB_PID:04X}");
    if ports.is_empty() {
        writeln!(out, "No OpenDIAG serial ports (USB {usb_id}) were found.")
            .map_err(output_failure)?;
    }
    for port in ports {
        let interface = match port.interface {
            Some(interface) => format!("interface {interface}"),
            None => "interface not reported".to_owned(),
        };
        let role = match port.role() {
            PortRole::Protocol => "protocol port",
            PortRole::NotProtocol => "not the protocol port",
            PortRole::Unknown => "role unknown; name the port yourself",
        };
        writeln!(
            out,
            "OpenDIAG  {}  USB {usb_id}  {interface}  {role}",
            port.name
        )
        .map_err(output_failure)?;
    }
    writeln!(
        out,
        "Enumeration lists USB {usb_id} ports only. No port was opened."
    )
    .map_err(output_failure)
}

/// Which registry view a J2534 driver registered in. A 32-bit driver registers in the 32-bit
/// view (AD-11); a 64-bit driver registers natively, which a 64-bit program reads as the 64-bit
/// view. On 32-bit Windows there is one view, and both names read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryView {
    Bits32,
    Bits64,
}

/// One device key found under a PassThruSupport version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    /// The registry view the key was read from.
    pub view: RegistryView,
    /// `04.04` or `05.00`.
    pub version: &'static str,
    /// The device subkey name.
    pub key: String,
    /// The `Name` value, when present.
    pub name: Option<String>,
    /// The `FunctionLibrary` value: the DLL path the driver registered.
    pub function_library: Option<String>,
}

/// What the failure says when the platform cannot enumerate. Each frontend adds the way round it
/// that fits it (the CLI names `--driver`).
pub const UNSUPPORTED_REASON: &str = "adapter enumeration reads the Windows PassThruSupport registry keys and is not supported on this platform";

/// The registry view a driver must be in for this program to load it: a 64-bit program cannot
/// load a 32-bit DLL, and the other way round.
pub const fn own_view() -> RegistryView {
    if cfg!(target_pointer_width = "64") {
        RegistryView::Bits64
    } else {
        RegistryView::Bits32
    }
}

/// The views a listing reads, this program's own first. A 32-bit program reads the 32-bit view
/// only, so its listing is what it always was. A 64-bit program reads both, so a machine with
/// only 32-bit drivers shows them (labelled with their view) and not "No J2534 devices are
/// registered"; it cannot load those, which the desktop list greys out.
pub fn listed_views() -> &'static [RegistryView] {
    if cfg!(target_pointer_width = "64") {
        &[RegistryView::Bits64, RegistryView::Bits32]
    } else {
        &[RegistryView::Bits32]
    }
}

/// Lists the devices in `listed_views`, or says why the platform cannot.
pub fn list() -> Result<Vec<Adapter>, Failure> {
    list_in(listed_views()).map_err(|failure| match failure {
        Failure::Unsupported(text) if text == UNSUPPORTED_REASON => Failure::Unsupported(format!(
            "{text}; pass the driver path with --driver instead"
        )),
        other => other,
    })
}

/// Lists the devices in each of `views`, in that order, or says why the platform cannot
/// (`UNSUPPORTED_REASON`, with no way round attached). A key that reads the same in two views
/// (32-bit Windows has one) is listed once.
pub fn list_in(views: &[RegistryView]) -> Result<Vec<Adapter>, Failure> {
    platform::list_in(views)
}

/// Prints the list. Each entry gives the registry subkey name and, under it, the `Name` value,
/// which is what `--device` takes (the driver matches `J2534-1:` plus its name, not the subkey),
/// and the library the driver registered.
pub fn render(adapters: &[Adapter], out: &mut dyn Write) -> Result<(), Failure> {
    if adapters.is_empty() {
        writeln!(out, "No J2534 devices are registered.").map_err(output_failure)?;
        return Ok(());
    }
    // The view is named only when the list holds a 64-bit entry, so the CLI, which reads the
    // 32-bit view alone, prints what it always did.
    let name_views = adapters
        .iter()
        .any(|adapter| adapter.view == RegistryView::Bits64);
    for adapter in adapters {
        let view = match (name_views, adapter.view) {
            (false, _) => "",
            (true, RegistryView::Bits32) => "  [32-bit registry view]",
            (true, RegistryView::Bits64) => "  [64-bit registry view]",
        };
        writeln!(
            out,
            "PassThruSupport.{}  {}{view}",
            adapter.version, adapter.key
        )
        .map_err(output_failure)?;
        if let Some(name) = &adapter.name {
            writeln!(out, "    Name:             {name}").map_err(output_failure)?;
        }
        if let Some(library) = &adapter.function_library {
            writeln!(out, "    FunctionLibrary:  {library}").map_err(output_failure)?;
        }
    }
    writeln!(
        out,
        "Enumeration reads the registry only. No driver was loaded."
    )
    .map_err(output_failure)?;
    writeln!(
        out,
        "Pass the Name value, not the key, as --device (and FunctionLibrary as --driver)."
    )
    .map_err(output_failure)
}

#[cfg(not(windows))]
mod platform {
    use super::{Adapter, RegistryView, UNSUPPORTED_REASON};
    use crate::error::Failure;

    pub fn list_in(_views: &[RegistryView]) -> Result<Vec<Adapter>, Failure> {
        Err(Failure::Unsupported(UNSUPPORTED_REASON.to_owned()))
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::ptr;

    use super::{Adapter, RegistryView};
    use crate::error::Failure;

    type Hkey = *mut c_void;
    type Lstatus = i32;

    const KEY_READ: u32 = 0x0002_0019;
    /// Read the 32-bit registry view, where 32-bit J2534 drivers register (AD-11).
    const KEY_WOW64_32KEY: u32 = 0x0200;
    /// Read the 64-bit registry view, where a 64-bit driver registers.
    const KEY_WOW64_64KEY: u32 = 0x0100;
    const ERROR_SUCCESS: Lstatus = 0;
    const ERROR_FILE_NOT_FOUND: Lstatus = 2;
    const ERROR_NO_MORE_ITEMS: Lstatus = 259;
    const REG_SZ: u32 = 1;
    const NAME_CHARS: usize = 256;

    /// The versions the list covers, in the order they are printed.
    const VERSIONS: [&str; 2] = ["04.04", "05.00"];

    #[link(name = "advapi32")]
    unsafe extern "system" {
        #[link_name = "RegOpenKeyExW"]
        fn reg_open_key_ex_w(
            key: Hkey,
            sub_key: *const u16,
            options: u32,
            sam: u32,
            result: *mut Hkey,
        ) -> Lstatus;

        #[link_name = "RegCloseKey"]
        fn reg_close_key(key: Hkey) -> Lstatus;

        #[link_name = "RegEnumKeyExW"]
        fn reg_enum_key_ex_w(
            key: Hkey,
            index: u32,
            name: *mut u16,
            name_len: *mut u32,
            reserved: *mut u32,
            class: *mut u16,
            class_len: *mut u32,
            last_write: *mut c_void,
        ) -> Lstatus;

        #[link_name = "RegQueryValueExW"]
        fn reg_query_value_ex_w(
            key: Hkey,
            value_name: *const u16,
            reserved: *mut u32,
            value_type: *mut u32,
            data: *mut u8,
            data_len: *mut u32,
        ) -> Lstatus;
    }

    /// HKEY_LOCAL_MACHINE. The Windows constant is a sign-extended LONG.
    fn local_machine() -> Hkey {
        (0x8000_0002_u32 as i32 as isize) as Hkey
    }

    /// An open registry key, closed when dropped.
    struct Key(Hkey);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the handle came from RegOpenKeyExW and is closed exactly once.
            unsafe {
                reg_close_key(self.0);
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn view_flag(view: RegistryView) -> u32 {
        match view {
            RegistryView::Bits32 => KEY_WOW64_32KEY,
            RegistryView::Bits64 => KEY_WOW64_64KEY,
        }
    }

    /// Opens `path` under `parent` for reading in `view`. `Ok(None)` when the key does not
    /// exist. Keys under an opened key are read in the same view.
    fn open_key(parent: Hkey, path: &str, view: RegistryView) -> Result<Option<Key>, Failure> {
        let path = wide(path);
        let mut handle: Hkey = ptr::null_mut();
        // SAFETY: `path` is NUL-terminated and lives across the call. `handle` is a
        // valid out-pointer.
        let status = unsafe {
            reg_open_key_ex_w(
                parent,
                path.as_ptr(),
                0,
                KEY_READ | view_flag(view),
                &mut handle,
            )
        };
        match status {
            ERROR_SUCCESS => Ok(Some(Key(handle))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            other => Err(Failure::Operation(format!(
                "cannot open registry key {path_text}: status {other}",
                path_text = String::from_utf16_lossy(&path[..path.len() - 1])
            ))),
        }
    }

    fn subkey_names(key: &Key) -> Result<Vec<String>, Failure> {
        let mut names = Vec::new();
        for index in 0u32.. {
            let mut buffer = [0u16; NAME_CHARS];
            let mut length = NAME_CHARS as u32;
            // SAFETY: `buffer` holds `length` characters, and the optional outputs are null.
            let status = unsafe {
                reg_enum_key_ex_w(
                    key.0,
                    index,
                    buffer.as_mut_ptr(),
                    &mut length,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            match status {
                ERROR_SUCCESS => {
                    names.push(String::from_utf16_lossy(&buffer[..length as usize]));
                }
                ERROR_NO_MORE_ITEMS => break,
                other => {
                    return Err(Failure::Operation(format!(
                        "cannot enumerate registry subkeys: status {other}"
                    )));
                }
            }
        }
        Ok(names)
    }

    /// Reads a REG_SZ value. Any other type, or a missing value, gives `None`.
    fn string_value(key: &Key, name: &str) -> Option<String> {
        let name = wide(name);
        let mut value_type = 0u32;
        let mut size = 0u32;
        // SAFETY: a null data pointer with a size out-pointer asks only for the size.
        let status = unsafe {
            reg_query_value_ex_w(
                key.0,
                name.as_ptr(),
                ptr::null_mut(),
                &mut value_type,
                ptr::null_mut(),
                &mut size,
            )
        };
        if status != ERROR_SUCCESS || value_type != REG_SZ || size == 0 {
            return None;
        }
        let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
        let mut size_bytes = (buffer.len() * 2) as u32;
        // SAFETY: `buffer` holds `size_bytes` bytes, and the driver writes at most that many.
        let status = unsafe {
            reg_query_value_ex_w(
                key.0,
                name.as_ptr(),
                ptr::null_mut(),
                &mut value_type,
                buffer.as_mut_ptr().cast::<u8>(),
                &mut size_bytes,
            )
        };
        if status != ERROR_SUCCESS || value_type != REG_SZ {
            return None;
        }
        let units = (size_bytes as usize / 2).min(buffer.len());
        let text = &buffer[..units];
        let end = text
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(text.len());
        Some(String::from_utf16_lossy(&text[..end]))
    }

    pub fn list_in(views: &[RegistryView]) -> Result<Vec<Adapter>, Failure> {
        let mut adapters: Vec<Adapter> = Vec::new();
        for &view in views {
            for version in VERSIONS {
                let path = format!("SOFTWARE\\PassThruSupport.{version}");
                let Some(root) = open_key(local_machine(), &path, view)? else {
                    continue;
                };
                for key in subkey_names(&root)? {
                    let Some(device) = open_key(root.0, &key, view)? else {
                        continue;
                    };
                    let adapter = Adapter {
                        view,
                        version,
                        name: string_value(&device, "Name"),
                        function_library: string_value(&device, "FunctionLibrary"),
                        key,
                    };
                    // 32-bit Windows has one view, so both names read the same keys.
                    let seen = adapters.iter().any(|known| {
                        known.version == adapter.version
                            && known.key == adapter.key
                            && known.function_library == adapter.function_library
                    });
                    if !seen {
                        adapters.push(adapter);
                    }
                }
            }
        }
        Ok(adapters)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencardev_transports::elm327::{PortDescription, UsbIds, opendiag_ports};

    /// The view a program loads drivers from is the first it lists. A 32-bit program lists that
    /// view alone (what the CLI always did); a 64-bit one adds the 32-bit view so the drivers it
    /// cannot load are still shown.
    #[test]
    fn a_program_lists_its_own_view_first_and_only_a_64_bit_one_adds_the_other() {
        let views = listed_views();
        assert_eq!(views[0], own_view());
        if cfg!(target_pointer_width = "64") {
            assert_eq!(own_view(), RegistryView::Bits64);
            assert_eq!(views, [RegistryView::Bits64, RegistryView::Bits32]);
        } else {
            assert_eq!(own_view(), RegistryView::Bits32);
            assert_eq!(views, [RegistryView::Bits32]);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn enumeration_is_refused_off_windows() {
        let failure = list().expect_err("not supported off Windows");
        assert!(matches!(failure, Failure::Unsupported(_)), "{failure:?}");
        assert_eq!(failure.exit_code(), 1);
        assert!(failure.to_string().contains("--driver"), "{failure}");
    }

    #[test]
    fn render_names_the_key_and_the_registered_library() {
        let adapters = vec![Adapter {
            view: RegistryView::Bits32,
            version: "05.00",
            key: "OpenDIAG - OpenDIAG".to_owned(),
            name: Some("OpenDIAG".to_owned()),
            function_library: Some("C:/OpenDIAG/opendiag32.dll".to_owned()),
        }];
        let mut out: Vec<u8> = Vec::new();

        render(&adapters, &mut out).expect("render");

        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.contains("PassThruSupport.05.00  OpenDIAG - OpenDIAG"),
            "{text}"
        );
        assert!(
            text.contains("FunctionLibrary:  C:/OpenDIAG/opendiag32.dll"),
            "{text}"
        );
        assert!(text.contains("No driver was loaded"), "{text}");
        // The key is not what the driver matches: the hint points at the Name line.
        assert!(
            text.contains("Pass the Name value, not the key, as --device"),
            "{text}"
        );
    }

    /// SIMULATED. The view is named only when the list holds a 64-bit entry, so the CLI's
    /// output (32-bit view only) is unchanged and the GUI can tell a 32-bit driver, which an
    /// x64 program cannot load, from a 64-bit one.
    #[test]
    fn render_names_the_registry_view_only_when_a_64_bit_entry_is_listed() {
        let entry = |view, library: &str| Adapter {
            view,
            version: "05.00",
            key: "OpenDIAG - OpenDIAG".to_owned(),
            name: None,
            function_library: Some(library.to_owned()),
        };
        let text = |adapters: &[Adapter]| {
            let mut out: Vec<u8> = Vec::new();
            render(adapters, &mut out).expect("render");
            String::from_utf8(out).expect("utf-8")
        };

        let only_32 = text(&[entry(RegistryView::Bits32, "C:/OpenDIAG/opendiag32.dll")]);
        assert!(!only_32.contains("registry view"), "{only_32}");

        let both = text(&[
            entry(RegistryView::Bits32, "C:/OpenDIAG/opendiag32.dll"),
            entry(RegistryView::Bits64, "C:/OpenDIAG/opendiag64.dll"),
        ]);
        assert!(
            both.contains("OpenDIAG - OpenDIAG  [32-bit registry view]"),
            "{both}"
        );
        assert!(
            both.contains("OpenDIAG - OpenDIAG  [64-bit registry view]"),
            "{both}"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn listing_in_any_view_is_refused_off_windows_with_no_cli_hint() {
        let failure = list_in(&[RegistryView::Bits32, RegistryView::Bits64]).expect_err("refused");
        assert_eq!(failure, Failure::Unsupported(UNSUPPORTED_REASON.to_owned()));
        assert!(!failure.to_string().contains("--driver"), "{failure}");
    }

    #[test]
    fn render_says_when_nothing_is_registered() {
        let mut out: Vec<u8> = Vec::new();
        render(&[], &mut out).expect("render");
        assert!(
            String::from_utf8(out)
                .expect("utf-8")
                .starts_with("No J2534 devices")
        );
    }

    fn described(name: &str, ids: Option<(u16, u16, Option<u8>)>) -> PortDescription {
        PortDescription {
            name: name.to_owned(),
            usb: ids.map(|(vid, pid, interface)| UsbIds {
                vid,
                pid,
                interface,
            }),
        }
    }

    fn rendered(ports: &[Elm327Port]) -> String {
        let mut out: Vec<u8> = Vec::new();
        render_elm327(ports, &mut out).expect("render");
        String::from_utf8(out).expect("utf-8")
    }

    /// SIMULATED (a made-up platform port list; no port is listed or opened). Only the
    /// ports with USB 1209:D1A6 reach the output, each flagged OpenDIAG with its
    /// interface, and other USB serial adapters and non-USB ports are never printed.
    #[test]
    fn elm327_listing_flags_opendiag_ports_and_omits_the_rest() {
        let platform = [
            described("COM3", Some((0x0403, 0x6001, None))),
            described("COM5", Some((0x1209, 0xD1A6, Some(0)))),
            described("COM6", Some((0x1209, 0xD1A6, Some(2)))),
            described("COM7", Some((0x1209, 0x0001, Some(0)))),
            described("COM1", None),
        ];
        let text = rendered(&opendiag_ports(&platform));

        assert!(
            text.contains("OpenDIAG  COM5  USB 1209:D1A6  interface 0  protocol port"),
            "{text}"
        );
        assert!(
            text.contains("OpenDIAG  COM6  USB 1209:D1A6  interface 2  not the protocol port"),
            "{text}"
        );
        for other in ["COM3", "COM7", "COM1"] {
            assert!(!text.contains(other), "{other} was listed: {text}");
        }
        assert_eq!(text.matches("OpenDIAG  ").count(), 2, "{text}");
        assert!(text.contains("No port was opened."), "{text}");
    }

    /// SIMULATED. A port whose interface the platform did not report is listed, but never
    /// called the protocol port.
    #[test]
    fn elm327_listing_does_not_guess_an_unreported_interface() {
        let platform = [described("/dev/ttyACM0", Some((0x1209, 0xD1A6, None)))];
        let text = rendered(&opendiag_ports(&platform));

        assert!(text.contains("interface not reported"), "{text}");
        assert!(text.contains("role unknown"), "{text}");
        assert!(!text.contains("  protocol port"), "{text}");
    }

    /// SIMULATED. With no OpenDIAG port the listing says so, and still says nothing was
    /// opened.
    #[test]
    fn elm327_listing_says_when_no_opendiag_port_exists() {
        let platform = [described("COM3", Some((0x0403, 0x6001, None)))];
        let text = rendered(&opendiag_ports(&platform));

        assert!(
            text.starts_with("No OpenDIAG serial ports (USB 1209:D1A6)"),
            "{text}"
        );
        assert!(!text.contains("COM3"), "{text}");
        assert!(text.contains("No port was opened."), "{text}");
    }
}
