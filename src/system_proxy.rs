//! Only change the active connection. Journal the fields we own before switching,
//! and restore them on disconnect or after a crash, even if the network changed.
use std::path::Path;

pub fn supported() -> bool {
    cfg!(any(target_os = "macos", windows))
}

#[cfg(any(target_os = "macos", windows))]
pub fn enable(dir: &Path, port: u16) -> Result<(), String> {
    journal::enable::<platform::Settings>(dir, port)
}

#[cfg(any(target_os = "macos", windows))]
pub fn restore(dir: &Path) -> Result<(), String> {
    journal::restore::<platform::Settings>(dir)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn enable(_: &Path, _: u16) -> Result<(), String> {
    Err("此平台请手动设置代理。".into())
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn restore(_: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(any(target_os = "macos", windows, test))]
mod journal {
    use serde::{de::DeserializeOwned, Deserialize, Serialize};
    use std::{fs, io::ErrorKind, path::Path};

    const FILE: &str = "system-proxy.json";
    pub const CONFLICT: &str = "系统已开启其他代理、PAC 或自动检测。请先关闭它，或改用手动代理。";

    pub trait Proxy: Serialize + DeserializeOwned + Clone + PartialEq {
        // On enable, reject active proxies before calling `edit`. On restore,
        // open the connection recorded in `original`, regardless of current route.
        fn update(
            original: Option<&Self>,
            edit: impl FnOnce(&Self) -> Result<Self, String>,
        ) -> Result<(), String>;
        fn local(&self, port: u16) -> Self;
        fn revert(&self, original: &Self, port: u16) -> Self {
            if *self == original.local(port) {
                original.clone()
            } else {
                self.clone()
            }
        }
    }

    #[derive(Serialize, Deserialize)]
    struct Backup<T> {
        port: u16,
        original: T,
    }

    pub fn enable<T: Proxy>(dir: &Path, port: u16) -> Result<(), String> {
        if port == 0 {
            return Err("系统代理端口无效。".into());
        }
        let mut recorded = false;
        let result = T::update(None, |current| {
            let file =
                tempfile::NamedTempFile::new_in(dir).map_err(|_| "无法创建代理恢复文件。")?;
            let snapshot = Backup {
                port,
                original: current,
            };
            serde_json::to_writer(&file, &snapshot).map_err(|_| "无法写入代理恢复文件。")?;
            file.as_file()
                .sync_all()
                .map_err(|_| "无法保存代理恢复文件。")?;
            file.persist_noclobber(dir.join(FILE))
                .map_err(|_| "无法保存系统代理设置，请检查是否有待恢复的代理。")?;
            recorded = true;
            Ok(current.local(port))
        });
        if let Err(error) = result {
            if recorded && restore::<T>(dir).is_err() {
                return Err(format!(
                    "{error} 自动回滚失败，请检查系统代理，重启客户端可重试。"
                ));
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn restore<T: Proxy>(dir: &Path) -> Result<(), String> {
        let path = dir.join(FILE);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err("无法读取系统代理恢复文件。".into()),
        };
        let backup: Backup<T> = serde_json::from_slice(&bytes)
            .map_err(|_| "系统代理恢复文件已损坏，请手动检查代理。")?;
        if backup.port == 0 {
            return Err("系统代理恢复文件中的端口无效，请手动检查代理。".into());
        }
        T::update(Some(&backup.original), |current| {
            Ok(current.revert(&backup.original, backup.port))
        })?;
        fs::remove_file(path).map_err(|_| "无法清理系统代理恢复文件。".into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::Cell;

        #[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
        struct Mock(u16);
        thread_local! {
            static STATE: Cell<Mock> = const { Cell::new(Mock(0)) };
            static FAIL: Cell<bool> = const { Cell::new(false) };
        }
        impl Proxy for Mock {
            fn update(
                original: Option<&Self>,
                edit: impl FnOnce(&Self) -> Result<Self, String>,
            ) -> Result<(), String> {
                if original.is_none() && STATE.get().0 != 0 {
                    return Err(CONFLICT.into());
                }
                STATE.set(edit(&STATE.get())?);
                if FAIL.replace(false) {
                    return Err("应用失败".into());
                }
                Ok(())
            }
            fn local(&self, port: u16) -> Self {
                Mock(port)
            }
        }

        #[test]
        fn preserves_existing_proxy_and_subsequent_user_changes() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            STATE.set(Mock(8999));
            assert!(enable::<Mock>(path, 7890).is_err());
            assert_eq!(STATE.get().0, 8999);
            assert!(!path.join(FILE).exists());
            STATE.set(Mock(0));
            enable::<Mock>(path, 7890).unwrap();
            STATE.set(Mock(8001));
            restore::<Mock>(path).unwrap();
            assert_eq!(STATE.get().0, 8001);
        }

        #[test]
        fn neither_overwrites_nor_applies_a_corrupt_backup() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            STATE.set(Mock(0));
            fs::write(path.join(FILE), b"{").unwrap();
            assert!(enable::<Mock>(path, 7890).is_err());
            assert!(restore::<Mock>(path).is_err());
            assert_eq!(STATE.get().0, 0);
            assert_eq!(fs::read(path.join(FILE)).unwrap(), b"{");
        }

        #[test]
        fn rolls_back_after_failed_apply_and_recovers_after_crash() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            STATE.set(Mock(0));
            FAIL.set(true);
            assert!(enable::<Mock>(path, 7890).is_err());
            assert_eq!(STATE.get().0, 0);
            assert!(!path.join(FILE).exists());
            enable::<Mock>(path, 7890).unwrap();
            assert_eq!(STATE.get().0, 7890);
            assert!(path.join(FILE).exists());
            restore::<Mock>(path).unwrap();
            restore::<Mock>(path).unwrap();
            assert_eq!(STATE.get().0, 0);
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::journal::{Proxy, CONFLICT};
    use core_foundation::{
        base::{CFType, CFTypeRef, TCFType},
        dictionary::{CFDictionary, CFMutableDictionary},
        number::CFNumber,
        string::CFString,
    };
    use serde::{Deserialize, Serialize};
    use std::ptr::null;
    use system_configuration_sys::{
        dynamic_store::SCDynamicStoreCopyValue,
        dynamic_store_copy_specific::SCDynamicStoreCopyProxies, network_configuration::*,
        preferences::*, schema_definitions::kSCEntNetProxies,
    };

    type Dict = CFDictionary<CFString, CFType>;
    type Mutable = CFMutableDictionary<CFString, CFType>;
    const READ_ERROR: &str = "无法读取当前网络的系统代理设置。";
    const ACCESS_ERROR: &str = "无法更改系统代理，请在 macOS 授权后重试。";

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn AuthorizationCreate(
            rights: CFTypeRef,
            environment: CFTypeRef,
            flags: u32,
            out: *mut AuthorizationRef,
        ) -> i32;
        fn AuthorizationFree(auth: AuthorizationRef, flags: u32) -> i32;
    }

    struct Auth(AuthorizationRef);
    impl Drop for Auth {
        fn drop(&mut self) {
            // SAFETY: This unique reference came from AuthorizationCreate.
            unsafe {
                AuthorizationFree(self.0, 0);
            }
        }
    }

    struct Locked(CFType);
    impl Drop for Locked {
        fn drop(&mut self) {
            // SAFETY: Only a locked preferences session is wrapped here.
            unsafe {
                SCPreferencesUnlock(self.0.as_CFTypeRef());
            }
        }
    }

    fn primary() -> Result<String, String> {
        for version in ["IPv4", "IPv6"] {
            let key = CFString::new(&format!("State:/Network/Global/{version}"));
            // SAFETY: These well-known dynamic store keys contain dictionaries.
            unsafe {
                let raw = SCDynamicStoreCopyValue(null(), key.as_concrete_TypeRef());
                if !raw.is_null() {
                    let state = Dict::wrap_under_create_rule(raw.cast());
                    if let Some(id) = state
                        .find(CFString::new("PrimaryService"))
                        .and_then(|v| v.downcast::<CFString>())
                    {
                        return Ok(id.to_string());
                    }
                }
            }
        }
        Err("未找到活动网络连接。".into())
    }

    fn number(dict: &Dict, key: &str) -> Result<Option<i32>, String> {
        dict.find(CFString::new(key))
            .map(|v| {
                v.downcast::<CFNumber>()
                    .and_then(|n| n.to_i32())
                    .ok_or_else(|| READ_ERROR.to_owned())
            })
            .transpose()
    }

    fn check(dict: &Dict) -> Result<(), String> {
        for key in [
            "HTTPEnable",
            "HTTPSEnable",
            "SOCKSEnable",
            "FTPEnable",
            "RTSPEnable",
            "GopherEnable",
            "ProxyAutoConfigEnable",
            "ProxyAutoDiscoveryEnable",
        ] {
            if number(dict, key)?.unwrap_or(0) != 0 {
                return Err(CONFLICT.into());
            }
        }
        Ok(())
    }

    #[derive(Clone, PartialEq, Serialize, Deserialize)]
    struct Endpoint {
        enabled: Option<i32>,
        server: Option<String>,
        port: Option<i32>,
    }
    impl Endpoint {
        fn read(dict: &Dict, prefix: &str) -> Result<Self, String> {
            let server = dict
                .find(CFString::new(&format!("{prefix}Proxy")))
                .map(|v| {
                    v.downcast::<CFString>()
                        .map(|s| s.to_string())
                        .ok_or(READ_ERROR)
                })
                .transpose()?;
            Ok(Self {
                enabled: number(dict, &format!("{prefix}Enable"))?,
                server,
                port: number(dict, &format!("{prefix}Port"))?,
            })
        }
        fn write(&self, dict: &mut Mutable, prefix: &str) {
            for (suffix, value) in [
                (
                    "Enable",
                    self.enabled.map(|v| CFNumber::from(v).into_CFType()),
                ),
                (
                    "Proxy",
                    self.server.as_ref().map(|v| CFString::new(v).into_CFType()),
                ),
                ("Port", self.port.map(|v| CFNumber::from(v).into_CFType())),
            ] {
                let key = CFString::new(&format!("{prefix}{suffix}"));
                if let Some(value) = value {
                    dict.set(key, value);
                } else {
                    dict.remove(key);
                }
            }
        }
    }

    #[derive(Clone, PartialEq, Serialize, Deserialize)]
    pub struct Settings {
        service: String,
        http: Endpoint,
        https: Endpoint,
    }

    impl Proxy for Settings {
        fn local(&self, port: u16) -> Self {
            let endpoint = Endpoint {
                enabled: Some(1),
                server: Some("127.0.0.1".into()),
                port: Some(port.into()),
            };
            Self {
                service: self.service.clone(),
                http: endpoint.clone(),
                https: endpoint,
            }
        }

        fn revert(&self, original: &Self, port: u16) -> Self {
            let local = original.local(port);
            let mut next = self.clone();
            if self.http == local.http {
                next.http = original.http.clone();
            }
            if self.https == local.https {
                next.https = original.https.clone();
            }
            next
        }

        fn update(
            original: Option<&Self>,
            edit: impl FnOnce(&Self) -> Result<Self, String>,
        ) -> Result<(), String> {
            // SAFETY: Retain owned Create/Copy results through the transaction.
            // Null store denotes the default session. The lock serializes writers.
            unsafe {
                let service = if let Some(saved) = original {
                    if saved.http.enabled.unwrap_or(0) != 0 || saved.https.enabled.unwrap_or(0) != 0
                    {
                        return Err("系统代理恢复文件无效，请手动检查代理。".into());
                    }
                    saved.service.clone()
                } else {
                    let proxies = SCDynamicStoreCopyProxies(null());
                    if proxies.is_null() {
                        return Err(READ_ERROR.into());
                    }
                    check(&Dict::wrap_under_create_rule(proxies))?;
                    primary()?
                };
                let mut auth = null();
                if AuthorizationCreate(null(), null(), 0, &mut auth) != 0 {
                    return Err(ACCESS_ERROR.into());
                }
                let auth = Auth(auth);
                let name = CFString::new("1516代理客户端");
                let prefs = SCPreferencesCreateWithAuthorization(
                    null(),
                    name.as_concrete_TypeRef(),
                    null(),
                    auth.0,
                );
                if prefs.is_null() {
                    return Err(ACCESS_ERROR.into());
                }
                let owner = CFType::wrap_under_create_rule(prefs);
                if SCPreferencesLock(prefs, 0) == 0 {
                    return Err(ACCESS_ERROR.into());
                }
                let _lock = Locked(owner);
                let network =
                    SCNetworkServiceCopy(prefs, CFString::new(&service).as_concrete_TypeRef());
                if network.is_null() {
                    return Err(READ_ERROR.into());
                }
                let _network = CFType::wrap_under_create_rule(network);
                let protocol = SCNetworkServiceCopyProtocol(network, kSCEntNetProxies);
                if protocol.is_null() {
                    return Err(READ_ERROR.into());
                }
                let _protocol = CFType::wrap_under_create_rule(protocol);
                let raw = SCNetworkProtocolGetConfiguration(protocol);
                if raw.is_null() {
                    return Err(READ_ERROR.into());
                }
                let dict = Dict::wrap_under_get_rule(raw);
                if original.is_none() {
                    if SCNetworkProtocolGetEnabled(protocol) == 0 || primary()? != service {
                        return Err(READ_ERROR.into());
                    }
                    check(&dict)?;
                }
                let current = Self {
                    service,
                    http: Endpoint::read(&dict, "HTTP")?,
                    https: Endpoint::read(&dict, "HTTPS")?,
                };
                let next = edit(&current)?;
                if next == current {
                    return Ok(());
                }
                let mut config = Mutable::from(&dict);
                if next.http != current.http {
                    next.http.write(&mut config, "HTTP");
                }
                if next.https != current.https {
                    next.https.write(&mut config, "HTTPS");
                }
                if SCNetworkProtocolSetConfiguration(protocol, config.as_concrete_TypeRef()) == 0
                    || SCPreferencesCommitChanges(prefs) == 0
                    || SCPreferencesApplyChanges(prefs) == 0
                {
                    return Err(ACCESS_ERROR.into());
                }
                Ok(())
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn preserves_disabled_values_and_skips_changed_endpoints() {
            let mut map = Mutable::new();
            map.set(
                CFString::new("ProxyAutoConfigEnable"),
                CFNumber::from(1).into_CFType(),
            );
            assert!(check(&map.to_immutable()).is_err());
            map.remove(CFString::new("ProxyAutoConfigEnable"));
            let old = Endpoint {
                enabled: None,
                server: Some("old.example".into()),
                port: Some(8999),
            };
            let settings = Settings {
                service: "wifi".into(),
                http: old.clone(),
                https: old.clone(),
            };
            let mut active = settings.local(7890);
            active.http.port = Some(8123);
            let restored = active.revert(&settings, 7890);
            assert_eq!(restored.http.port, Some(8123));
            active.https.write(&mut map, "HTTPS");
            restored.https.write(&mut map, "HTTPS");
            assert!(Endpoint::read(&map.to_immutable(), "HTTPS").unwrap() == old);
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::journal::{Proxy, CONFLICT};
    use serde::{Deserialize, Serialize};
    use std::{mem::size_of, ptr::null};
    use windows_sys::Win32::{Foundation::GlobalFree, Networking::WinInet::*};

    type List = INTERNET_PER_CONN_OPTION_LISTW;
    type OptionW = INTERNET_PER_CONN_OPTIONW;
    const ERROR: &str = "无法读取或更新 Windows 系统代理，请检查网络设置和管理策略。";

    #[derive(Clone, PartialEq, Serialize, Deserialize)]
    pub struct Settings {
        flags: u32,
        server: Vec<u16>,
    }

    // A null connection name targets the user's LAN, without touching dial-up
    // entries, bypass rules, or the stored auto-configuration URL.
    fn list(options: &mut [OptionW]) -> List {
        List {
            dwSize: size_of::<List>() as u32,
            dwOptionCount: options.len() as u32,
            pOptions: options.as_mut_ptr(),
            ..List::default()
        }
    }

    fn current() -> Result<Settings, String> {
        let mut options = [OptionW::default(); 2];
        // FLAGS_UI includes auto-detect even when WPAD found no PAC file.
        options[0].dwOption = INTERNET_PER_CONN_FLAGS_UI;
        options[1].dwOption = INTERNET_PER_CONN_PROXY_SERVER;
        let mut query = list(&mut options);
        let mut size = query.dwSize;
        // SAFETY: `options` is live for this call. WinINet supplies an owned,
        // null-terminated UTF-16 value, released once with GlobalFree.
        unsafe {
            if InternetQueryOptionW(
                null(),
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                (&mut query as *mut List).cast(),
                &mut size,
            ) == 0
            {
                return Err(ERROR.into());
            }
            let ptr = options[1].Value.pszValue;
            let mut server = Vec::new();
            if !ptr.is_null() {
                while *ptr.add(server.len()) != 0 {
                    server.push(*ptr.add(server.len()));
                }
                GlobalFree(ptr.cast());
            }
            Ok(Settings {
                flags: options[0].Value.dwValue,
                server,
            })
        }
    }

    impl Proxy for Settings {
        fn local(&self, port: u16) -> Self {
            Self {
                flags: PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY,
                server: format!("127.0.0.1:{port}").encode_utf16().collect(),
            }
        }

        fn revert(&self, original: &Self, port: u16) -> Self {
            if self.server != original.local(port).server || self.flags & PROXY_TYPE_PROXY == 0 {
                return self.clone();
            }
            // Preserve PAC or auto-discovery independently enabled by the user.
            Self {
                flags: (self.flags & !(PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY)) | original.flags,
                server: original.server.clone(),
            }
        }

        fn update(
            original: Option<&Self>,
            edit: impl FnOnce(&Self) -> Result<Self, String>,
        ) -> Result<(), String> {
            if original.is_some_and(|saved| {
                saved.flags & !PROXY_TYPE_DIRECT != 0 || saved.server.contains(&0)
            }) {
                return Err("系统代理恢复文件无效，请手动检查代理。".into());
            }
            let before = current()?;
            if original.is_none() && before.flags & !PROXY_TYPE_DIRECT != 0 {
                return Err(CONFLICT.into());
            }
            let mut next = edit(&before)?;
            if next == before {
                return Ok(());
            }
            next.server.push(0);
            let mut options = [OptionW::default(); 2];
            options[0].dwOption = INTERNET_PER_CONN_FLAGS;
            options[0].Value.dwValue = next.flags;
            options[1].dwOption = INTERNET_PER_CONN_PROXY_SERVER;
            options[1].Value.pszValue = next.server.as_mut_ptr();
            let change = list(&mut options);
            // WinINet has no preferences lock. Recheck immediately before writing.
            if current()? != before {
                return Err("系统代理刚刚发生变化，请重试。".into());
            }
            // SAFETY: The option list, entries and terminated string outlive
            // the synchronous call. The two notifications take no buffer.
            unsafe {
                if InternetSetOptionW(
                    null(),
                    INTERNET_OPTION_PER_CONNECTION_OPTION,
                    (&change as *const List).cast(),
                    change.dwSize,
                ) == 0
                    || InternetSetOptionW(null(), INTERNET_OPTION_SETTINGS_CHANGED, null(), 0) == 0
                    || InternetSetOptionW(null(), INTERNET_OPTION_REFRESH, null(), 0) == 0
                {
                    return Err(ERROR.into());
                }
            }
            Ok(())
        }
    }
}
