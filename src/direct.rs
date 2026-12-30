//! This computer's own Wi-Fi for the devices that watch the stage (`crate::share`): no router in between.
//! NetworkManager makes it on Linux (with `direct.sh` when the card is in use), the Mobile Hotspot on Windows 10 and later,
//! Wi-Fi Direct on Android.

#[cfg(not(target_os = "android"))]
use std::io::{BufRead, BufReader};
#[cfg(not(any(windows, target_os = "android")))]
use std::io::Write;
#[cfg(not(target_os = "android"))]
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

pub struct Wifi {
    pub ssid: String,
    pub password: String,
    /// This computer there.
    pub ip: String,
}

impl Wifi {
    /// What phones understand in a QR code.
    pub fn code(&self) -> String {
        let esc = |s: &str| s.chars().flat_map(|c| r#"\;,:""#.contains(c).then_some('\\').into_iter().chain([c])).collect::<String>();
        format!("WIFI:T:WPA;S:{};P:{};;", esc(&self.ssid), esc(&self.password))
    }
}

pub enum State {
    Starting,
    On(Wifi),
    Failed(String),
    /// Nobody gave the computer's password, or allowed it on Android.
    Refused,
}

/// What `start` says when it was not allowed.
const REFUSED: &str = "refused";

/// The Wi-Fi is there until this is dropped.
pub struct Direct {
    pub state: Arc<Mutex<State>>,
    /// Kept by the thread that starts it, for whoever is last to take down.
    running: Arc<Mutex<Option<Running>>>,
}

impl Direct {
    pub fn start(password: String) -> Self {
        let d = Direct { state: Arc::new(Mutex::new(State::Starting)), running: Arc::new(Mutex::new(None)) };
        let (state, running) = (d.state.clone(), Arc::downgrade(&d.running));
        std::thread::spawn(move || {
            let new = match start(&password) {
                Ok((wifi, on)) => {
                    // given up meanwhile: `on` is dropped, which takes it down
                    if let Some(r) = running.upgrade() {
                        *r.lock().unwrap() = Some(on);
                    }
                    State::On(wifi)
                }
                Err(e) if e == REFUSED => State::Refused,
                Err(e) => {
                    #[cfg(not(target_os = "android"))]
                    log::error!("own Wi-Fi: {e}");
                    State::Failed(e)
                }
            };
            *state.lock().unwrap() = new;
        });
        d
    }
}

/// What a program printed, or its complaint.
#[cfg(not(target_os = "android"))]
fn output(c: &mut Command) -> Result<String, String> {
    let out = c.stdin(Stdio::null()).output().map_err(|e| format!("{}: {e}", c.get_program().display()))?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    if out.status.success() { Ok(text(&out.stdout)) } else { Err(format!("{}: {}", c.get_program().display(), text(&out.stderr))) }
}

// ---------- Linux ----------

#[cfg(not(any(windows, target_os = "android")))]
const NAME: &str = "Ultra Karaoke";
/// A second interface on the same Wi-Fi card, so that the computer can stay on its router, and the bridge it hangs on:
/// NetworkManager gives out addresses and shares the internet there.
#[cfg(not(any(windows, target_os = "android")))]
const EXTRA: &str = "ukscreen0";
#[cfg(not(any(windows, target_os = "android")))]
const BRIDGE: &str = "ukbridge0";

/// The script behind a second interface, if there is one.
#[cfg(not(any(windows, target_os = "android")))]
struct Running(Option<Child>);

#[cfg(not(any(windows, target_os = "android")))]
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(c) = &mut self.0 {
            drop(c.stdin.take()); // it ends by itself
        }
        let _ = output(Command::new("nmcli").args(["connection", "delete", "id", NAME]));
    }
}

#[cfg(not(any(windows, target_os = "android")))]
fn start(password: &str) -> Result<(Wifi, Running), String> {
    let nmcli = |args: &[&str]| output(Command::new("nmcli").args(args));
    // left behind by a crash
    let _ = nmcli(&["connection", "delete", "id", NAME]);
    let list = nmcli(&["-t", "-f", "DEVICE,TYPE,STATE", "device"])?;
    let (card, busy) = card(&list).ok_or(crate::i18n::t("เครื่องนี้ไม่มี Wi-Fi"))?;
    let mut on = Running(None); // from here on there may be something to take down
    let mut add = vec!["connection", "add", "save", "no", "con-name", NAME, "autoconnect", "no", "type"];
    if busy {
        add.extend(["bridge", "ifname", BRIDGE, "bridge.stp", "no"]);
    } else {
        add.extend(["wifi", "ifname", &card, "ssid", NAME, "802-11-wireless.mode", "ap"]);
        add.extend(["wifi-sec.key-mgmt", "wpa-psk", "wifi-sec.proto", "rsn", "wifi-sec.pairwise", "ccmp", "wifi-sec.psk", password]);
    }
    add.extend(["ipv4.method", "shared", "ipv6.method", "disabled"]);
    nmcli(&add)?;
    nmcli(&["-w", "30", "connection", "up", "id", NAME])?;
    if busy {
        // both have to be on the router's channel
        let mhz = mhz(&output(Command::new("iw").args(["dev", &card, "info"]))?).ok_or("iw: no channel")?;
        let mut c = Command::new("pkexec");
        c.args(["sh", "-c", include_str!("direct.sh"), "sh", &card, &mhz, EXTRA, BRIDGE, NAME]);
        let c = on.0.insert(c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("pkexec: {e}"))?);
        writeln!(c.stdin.as_mut().unwrap(), "{password}").map_err(|e| format!("pkexec: {e}"))?;
        let mut line = String::new();
        let _ = BufReader::new(c.stdout.take().unwrap()).read_line(&mut line);
        if line.trim() != "on" {
            // pkexec's own: the window was closed (126), no right password (127)
            if line.is_empty() && matches!(c.wait().ok().and_then(|s| s.code()), Some(126 | 127)) {
                return Err(REFUSED.into());
            }
            return Err(if line.trim().is_empty() { "pkexec".into() } else { line.trim().into() });
        }
    }
    // the bridge gets its address after the interface
    let mut ip = String::new();
    for _ in 0..50 {
        ip = nmcli(&["-g", "IP4.ADDRESS", "device", "show", if busy { BRIDGE } else { &card }])?;
        if !ip.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let ip = ip.split('/').next().filter(|ip| !ip.is_empty()).ok_or("NetworkManager: no address")?.to_string();
    Ok((Wifi { ssid: NAME.into(), password: password.into(), ip }, on))
}

/// The Wi-Fi card, and whether it is in use. A free one goes first.
#[cfg(not(any(windows, target_os = "android")))]
fn card(list: &str) -> Option<(String, bool)> {
    let all = list.lines().filter_map(|l| {
        let mut f = l.split(':');
        let (device, kind, state) = (f.next()?, f.next()?, f.next()?);
        (kind == "wifi" && device != EXTRA && !["unavailable", "unmanaged"].contains(&state)).then(|| (device.to_string(), state != "disconnected"))
    });
    all.min_by_key(|c| c.1)
}

/// From `iw dev … info`: the 5745 of "channel 149 (5745 MHz), width: …".
#[cfg(not(any(windows, target_os = "android")))]
fn mhz(info: &str) -> Option<String> {
    let l = info.lines().find_map(|l| l.trim().strip_prefix("channel "))?;
    let mhz: f32 = l.split_once(" (")?.1.split(' ').next()?.parse().ok()?;
    Some((mhz as u32).to_string())
}

// ---------- Windows ----------

/// PowerShell, as the functions are not in the Windows versions the program also has to start on. It takes the Mobile
/// Hotspot down when its input ends, which it also does when this program crashes.
#[cfg(windows)]
const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
try {
  Add-Type -AssemblyName System.Runtime.WindowsRuntime
  $asTask = [WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' } | Select-Object -First 1
  $null = [Windows.Networking.Connectivity.NetworkInformation, Windows.Networking.Connectivity, ContentType = WindowsRuntime]
  $null = [Windows.Networking.NetworkOperators.NetworkOperatorTetheringManager, Windows.Networking.NetworkOperators, ContentType = WindowsRuntime]
  $result = [Windows.Networking.NetworkOperators.NetworkOperatorTetheringOperationResult]
  function Run($op) { $task = $asTask.MakeGenericMethod($result).Invoke($null, @($op)); $task.Wait(); if ($task.Result.Status -ne 'Success') { throw "Mobile Hotspot: $($task.Result.Status) $($task.Result.AdditionalErrorMessage)" } }
  $net = [Windows.Networking.Connectivity.NetworkInformation]::GetInternetConnectionProfile()
  if (-not $net) { throw 'Mobile Hotspot: no internet connection' }
  $spot = [Windows.Networking.NetworkOperators.NetworkOperatorTetheringManager]::CreateFromConnectionProfile($net)
  $before = $spot.TetheringOperationalState -eq 'On'
  if (-not $before) { Run ($spot.StartTetheringAsync()) }
  $cfg = $spot.GetCurrentAccessPointConfiguration()
  [Console]::WriteLine('on'); [Console]::WriteLine($cfg.Ssid); [Console]::WriteLine($cfg.Passphrase)
  $end = [Console]::In.ReadLineAsync()
  # Windows turns it off after some minutes without devices
  while (-not $end.Wait(5000)) { if ($spot.TetheringOperationalState -eq 'Off') { Run ($spot.StartTetheringAsync()) } }
  if (-not $before) { Run ($spot.StopTetheringAsync()) }
} catch { [Console]::WriteLine('error'); [Console]::WriteLine($_.Exception.Message) }
"#;

#[cfg(windows)]
struct Running(Child);

#[cfg(windows)]
impl Drop for Running {
    fn drop(&mut self) {
        drop(self.0.stdin.take()); // it ends by itself
    }
}

/// The password is the one Windows has for its hotspot, which phones may know already.
#[cfg(windows)]
fn start(_: &str) -> Result<(Wifi, Running), String> {
    use base64::Engine;
    let script: Vec<u8> = SCRIPT.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut c = crate::youtube::no_window(Command::new("powershell"));
    c.args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &base64::prelude::BASE64_STANDARD.encode(script)]);
    let mut on = Running(c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("powershell: {e}"))?);
    let mut lines = BufReader::new(on.0.stdout.take().unwrap()).lines().map_while(Result::ok);
    let mut line = || lines.next().unwrap_or_default().trim().to_string();
    if line() != "on" {
        let e = line();
        return Err(if e.is_empty() { "powershell".into() } else { e });
    }
    Ok((Wifi { ssid: line(), password: line(), ip: "192.168.137.1".into() }, on))
}

// ---------- Android ----------

/// Its number in `OwnWifi.kt`.
#[cfg(target_os = "android")]
struct Running(String);

#[cfg(target_os = "android")]
impl Drop for Running {
    fn drop(&mut self) {
        let number = std::mem::take(&mut self.0);
        std::thread::spawn(move || rfd::activity("ownWifiOff", &[&number])); // the stage goes on meanwhile
    }
}

#[cfg(target_os = "android")]
fn start(password: &str) -> Result<(Wifi, Running), String> {
    let answer = rfd::activity("ownWifi", &[password]).unwrap_or_default();
    let lines: Vec<&str> = answer.lines().collect();
    match lines[..] {
        ["on", number, ssid, password, ip] => Ok((Wifi { ssid: ssid.into(), password: password.into(), ip: ip.into() }, Running(number.into()))),
        ["refused"] => Err(REFUSED.into()),
        ["error", ref why @ ..] => Err(why.join(" ")),
        _ => Err("Wi-Fi Direct".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With a stand-in for pkexec first in PATH that ends with 126. Needs a Wi-Fi card in use.
    #[cfg(not(any(windows, target_os = "android")))]
    #[test]
    #[ignore]
    fn no_password_given() {
        let d = Direct::start("012345678901".into());
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(200));
            match &*d.state.lock().unwrap() {
                State::Starting => {}
                State::Refused => return,
                State::On(_) => panic!("on"),
                State::Failed(e) => panic!("{e}"),
            }
        }
        panic!("still starting");
    }

    #[test]
    fn wifi_code() {
        let w = Wifi { ssid: "a;b".into(), password: r"c\d".into(), ip: String::new() };
        assert_eq!(w.code(), r"WIFI:T:WPA;S:a\;b;P:c\\d;;");
    }

    #[cfg(not(any(windows, target_os = "android")))]
    #[test]
    fn finds_the_card() {
        let list = "wlan0:wifi:connected\nlo:loopback:connected (externally)\np2p-dev-wlan0:wifi-p2p:disconnected";
        assert_eq!(card(list), Some(("wlan0".into(), true)));
        assert_eq!(card(&format!("{list}\nukscreen0:wifi:disconnected\nwlan1:wifi:disconnected")), Some(("wlan1".into(), false)));
        assert_eq!(card("eth0:ethernet:connected\nwlan0:wifi:unavailable"), None);
    }

    #[cfg(not(any(windows, target_os = "android")))]
    #[test]
    fn stays_on_the_channel() {
        assert_eq!(mhz("Interface wlan0\n\ttype managed\n\tchannel 149 (5745 MHz), width: 80 MHz, center1: 5775 MHz\n"), Some("5745".into()));
        assert_eq!(mhz("Interface wlan0"), None);
    }
}
