//! Wi-Fi networks: listing, connecting, forgetting.

use super::admin::Fail;
use crate::win::{from_wide, wide};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::core::{GUID, PCWSTR};

pub struct Network {
    pub name: String,
    pub signal: u32,
    pub secured: bool,
    pub auth: i32,
    pub connected: bool,
    pub saved: bool,
}

struct Wlan(HANDLE);
impl Drop for Wlan {
    fn drop(&mut self) {
        // SAFETY: our own handle.
        unsafe { WlanCloseHandle(self.0, None) };
    }
}
impl Wlan {
    fn open() -> Result<Self, u32> {
        let (mut v, mut h) = (0, HANDLE::default());
        // SAFETY: writes to live locals.
        match unsafe { WlanOpenHandle(2, None, &mut v, &mut h) } {
            0 => Ok(Self(h)),
            e => Err(e),
        }
    }
    fn adapters(&self) -> Result<Vec<GUID>, u32> {
        let mut p = std::ptr::null_mut();
        // SAFETY: the list has as many entries as it says, and is freed.
        unsafe {
            match WlanEnumInterfaces(self.0, None, &mut p) {
                0 => {
                    let v = std::slice::from_raw_parts((*p).InterfaceInfo.as_ptr(), (*p).dwNumberOfItems as usize);
                    let v = v.iter().map(|i| i.InterfaceGuid).collect();
                    WlanFreeMemory(p.cast());
                    Ok(v)
                }
                e => Err(e),
            }
        }
    }
}
/// Runs `f` for the adapters until one succeeds.
fn first(f: impl Fn(HANDLE, &GUID) -> u32) -> u32 {
    let w = match Wlan::open() {
        Ok(w) => w,
        Err(e) => return e,
    };
    let mut last = 1168; // not found
    for a in w.adapters().unwrap_or_default() {
        last = f(w.0, &a);
        if last == 0 {
            break;
        }
    }
    last
}

pub fn list() -> Result<Vec<Network>, u32> {
    let w = Wlan::open()?;
    let mut out: Vec<Network> = vec![];
    for a in w.adapters()? {
        // The result comes later: for the next look.
        // SAFETY: the list has as many entries as it says, and is freed.
        unsafe {
            WlanScan(w.0, &a, None, None, None);
            let mut p = std::ptr::null_mut();
            let e = WlanGetAvailableNetworkList(w.0, &a, 0, None, &mut p);
            if e != 0 {
                return Err(e);
            }
            for n in std::slice::from_raw_parts((*p).Network.as_ptr(), (*p).dwNumberOfItems as usize) {
                let ssid = &n.dot11Ssid.ucSSID[..(n.dot11Ssid.uSSIDLength as usize).min(32)];
                let profile = from_wide(&n.strProfileName);
                let new = Network {
                    name: if profile.is_empty() { String::from_utf8_lossy(ssid).into_owned() } else { profile },
                    signal: n.wlanSignalQuality,
                    secured: n.bSecurityEnabled.as_bool(),
                    auth: n.dot11DefaultAuthAlgorithm.0,
                    connected: n.dwFlags & 1 != 0,
                    saved: n.dwFlags & 2 != 0,
                };
                // Windows lists a saved network twice.
                match out.iter_mut().find(|o| o.name == new.name) {
                    _ if new.name.is_empty() => {}
                    Some(o) => {
                        o.connected |= new.connected;
                        o.saved |= new.saved;
                        o.signal = o.signal.max(new.signal);
                    }
                    None => out.push(new),
                }
            }
            WlanFreeMemory(p.cast());
        }
    }
    out.sort_by_key(|n| (!n.connected, !n.saved, 100 - n.signal.min(100)));
    Ok(out)
}

pub fn connect(profile: &str) -> u32 {
    let n = wide(profile);
    let p = WLAN_CONNECTION_PARAMETERS {
        wlanConnectionMode: wlan_connection_mode_profile,
        strProfile: PCWSTR(n.as_ptr()),
        dot11BssType: dot11_BSS_type_infrastructure,
        ..Default::default()
    };
    // SAFETY: everything outlives the call.
    let e = first(|h, a| unsafe { WlanConnect(h, a, &p, None) });
    if e == 0 {
        // It goes on by itself; wait so that the list shows the result.
        std::thread::sleep(std::time::Duration::from_secs(4));
    }
    e
}
pub fn disconnect() -> u32 {
    // SAFETY: as above.
    first(|h, a| unsafe { WlanDisconnect(h, a, None) })
}
pub fn forget(profile: &str) -> u32 {
    let n = wide(profile);
    // SAFETY: as above.
    first(|h, a| unsafe { WlanDeleteProfile(h, a, PCWSTR(n.as_ptr()), None) })
}

/// Saves a new network and connects to it.
pub fn join(name: &str, auth: i32, password: &str) -> Result<u32, Fail> {
    let x = wide(profile(name, auth, password)?);
    // SAFETY: as above.
    let e = first(|h, a| unsafe {
        let mut why = 0;
        WlanSetProfile(h, a, 0, PCWSTR(x.as_ptr()), PCWSTR::null(), true, None, &mut why)
    });
    Ok(if e == 0 { connect(name) } else { e })
}
fn profile(name: &str, auth: i32, password: &str) -> Result<String, Fail> {
    let (auth, cipher) = match auth {
        1 => ("open", "none"),
        4 => ("WPAPSK", "AES"),
        7 => ("WPA2PSK", "AES"),
        9 => ("WPA3SAE", "AES"),
        _ => return Err("This kind of network (work or school, or WEP) can't be added here".into()),
    };
    if cipher != "none" && !(8..=63).contains(&password.len()) {
        return Err("The password has 8 to 63 characters".into());
    }
    let safe = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let key = if cipher == "none" {
        String::new()
    } else {
        format!("<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", safe(password))
    };
    let name = safe(name);
    Ok(format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name>\
         <SSIDConfig><SSID><name>{name}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode>\
         <MSM><security><authEncryption><authentication>{auth}</authentication><encryption>{cipher}</encryption><useOneX>false</useOneX>\
         </authEncryption>{key}</security></MSM></WLANProfile>"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_safe_and_complete() {
        let x = profile("A&B <1>", 7, "p&ss<word").unwrap();
        assert!(x.contains("<name>A&amp;B &lt;1&gt;</name>") && x.contains("<keyMaterial>p&amp;ss&lt;word</keyMaterial>") && x.contains("WPA2PSK"));
        assert!(!profile("Cafe", 1, "").unwrap().contains("sharedKey"));
        assert!(profile("x", 7, "short").is_err() && profile("x", 6, "long enough").is_err());
    }
}
