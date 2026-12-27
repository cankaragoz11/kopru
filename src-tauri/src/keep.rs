//! Keeps phones connected over Wi-Fi. A sleeping phone, a router restart or a
//! PC that was switched off ends the connection; this dials the same address
//! again until the phone answers or the user disconnects it. (Phones paired
//! with the QR code also announce themselves, and adb connects those itself.)

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::device::Device;
use crate::{pairing, share, AppState};

const TICK: Duration = Duration::from_secs(3);
/// Phones to keep; the oldest is forgotten first.
const MAX: usize = 4;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WifiPhone {
    /// ip:port, also the serial adb gives this connection.
    pub addr: String,
    /// `Device::backup_id`; empty until the phone has been seen once.
    #[serde(default)]
    pub id: String,
}

/// Remembers an address the user connected to.
pub fn add(list: &mut Vec<WifiPhone>, addr: &str) {
    let id = list
        .iter()
        .find(|p| p.addr == addr)
        .map(|p| p.id.clone())
        .unwrap_or_default();
    list.retain(|p| p.addr != addr);
    list.insert(
        0,
        WifiPhone {
            addr: addr.to_string(),
            id,
        },
    );
    list.truncate(MAX);
}

#[derive(Debug, PartialEq)]
enum Step {
    /// Nothing to do.
    Fine,
    /// First time we see which phone lives at this address.
    Learn(String),
    /// Another phone answers at this address now (new network, new IP).
    Stranger,
    /// adb still lists the connection but the phone is gone.
    Stale,
    /// Not connected.
    Dial,
}

fn step(p: &WifiPhone, devices: &[Device]) -> Step {
    if let Some(d) = devices.iter().find(|d| d.serial == p.addr) {
        return match d.state.as_str() {
            "device" if d.ready => match (p.id.is_empty(), p.id == d.backup_id()) {
                (true, _) => Step::Learn(d.backup_id()),
                (_, true) => Step::Fine,
                _ => Step::Stranger,
            },
            "offline" => Step::Stale,
            _ => Step::Fine,
        };
    }
    // The same phone is here another way (cable, or announced over the network).
    let elsewhere = !p.id.is_empty()
        && devices
            .iter()
            .any(|d| d.state == "device" && d.ready && d.backup_id() == p.id);
    if elsewhere {
        Step::Fine
    } else {
        Step::Dial
    }
}

/// Often at first (the phone just woke up), then once a minute.
fn wait(tries: u32) -> Duration {
    match tries {
        0 => Duration::ZERO,
        1..=10 => Duration::from_secs(6),
        _ => Duration::from_secs(60),
    }
}

/// A quick look at the port first: adb itself would block for many seconds
/// on an address nobody answers. Only addresses in the local network.
async fn answers(addr: &str) -> bool {
    let Ok(sock) = addr.parse::<SocketAddr>() else {
        return false;
    };
    share::is_private(sock.ip())
        && matches!(
            tokio::time::timeout(
                Duration::from_millis(1500),
                tokio::net::TcpStream::connect(sock)
            )
            .await,
            Ok(Ok(_))
        )
}

fn store(state: &AppState, change: impl FnOnce(&mut Vec<WifiPhone>)) {
    let mut s = state.settings.lock().unwrap();
    change(&mut s.wifi_phones);
    let _ = s.save(&state.app);
}

pub fn spawn(state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        // Address -> failed tries and the last one.
        let mut tries: HashMap<String, (u32, Instant)> = HashMap::new();
        loop {
            tokio::time::sleep(TICK).await;
            let phones = {
                let s = state.settings.lock().unwrap();
                if s.wifi_reconnect {
                    s.wifi_phones.clone()
                } else {
                    Vec::new()
                }
            };
            tries.retain(|a, _| phones.iter().any(|p| &p.addr == a));
            if phones.is_empty() {
                continue;
            }
            let devices = state.devices.list().await;
            for p in &phones {
                match step(p, &devices) {
                    Step::Fine => {
                        tries.remove(&p.addr);
                    }
                    Step::Learn(id) => store(&state, |l| {
                        if let Some(x) = l.iter_mut().find(|x| x.addr == p.addr) {
                            x.id = id;
                        }
                    }),
                    Step::Stranger => {
                        let _ = pairing::disconnect(&p.addr).await;
                        store(&state, |l| l.retain(|x| x.addr != p.addr));
                    }
                    s @ (Step::Stale | Step::Dial) => {
                        let (n, at) = tries.get(&p.addr).copied().unwrap_or((0, Instant::now()));
                        if at.elapsed() < wait(n) {
                            continue;
                        }
                        tries.insert(p.addr.clone(), (n + 1, Instant::now()));
                        if !answers(&p.addr).await {
                            continue;
                        }
                        if s == Step::Stale {
                            let _ = pairing::disconnect(&p.addr).await;
                        }
                        // The user may have pressed Disconnect meanwhile.
                        let wanted = |s: &AppState| {
                            let s = s.settings.lock().unwrap();
                            s.wifi_reconnect && s.wifi_phones.iter().any(|x| x.addr == p.addr)
                        };
                        if wanted(&state)
                            && pairing::connect(&p.addr).await.is_ok()
                            && !wanted(&state)
                        {
                            let _ = pairing::disconnect(&p.addr).await;
                        }
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Connection;

    const ADDR: &str = "192.168.1.20:5555";

    fn dev(serial: &str, state: &str, hw: &str) -> Device {
        Device {
            serial: serial.into(),
            state: state.into(),
            connection: Connection::of(serial),
            hardware: Some(hw.into()),
            ready: true,
            ..Default::default()
        }
    }

    fn phone(hw: &str) -> WifiPhone {
        WifiPhone {
            addr: ADDR.into(),
            id: if hw.is_empty() {
                String::new()
            } else {
                dev(ADDR, "device", hw).backup_id()
            },
        }
    }

    #[test]
    fn dials_only_when_the_phone_is_really_gone() {
        assert_eq!(step(&phone("A"), &[]), Step::Dial);
        assert_eq!(step(&phone("A"), &[dev("R5C1", "device", "B")]), Step::Dial);
        assert_eq!(step(&phone("A"), &[dev(ADDR, "device", "A")]), Step::Fine);
        assert_eq!(
            step(&phone("A"), &[dev("R5C1", "device", "A")]),
            Step::Fine,
            "the same phone on the cable"
        );
        assert_eq!(step(&phone("A"), &[dev(ADDR, "offline", "A")]), Step::Stale);
        assert_eq!(
            step(&phone("A"), &[dev(ADDR, "unauthorized", "A")]),
            Step::Fine
        );
    }

    #[test]
    fn learns_the_phone_and_notices_a_stranger() {
        let a = dev(ADDR, "device", "A");
        assert_eq!(
            step(&phone(""), std::slice::from_ref(&a)),
            Step::Learn(a.backup_id())
        );
        assert_eq!(step(&phone("B"), &[a]), Step::Stranger);
    }

    #[test]
    fn details_still_loading_is_not_a_stranger() {
        let mut d = dev(ADDR, "device", "A");
        d.ready = false;
        d.hardware = None;
        assert_eq!(step(&phone("A"), &[d]), Step::Fine);
    }

    #[test]
    fn list_keeps_ids_and_stays_short() {
        let mut l = vec![phone("A")];
        for i in 1..=5 {
            add(&mut l, &format!("192.168.1.{i}:5555"));
        }
        assert_eq!(l.len(), MAX);
        assert!(l.iter().all(|p| p.addr != ADDR), "oldest is forgotten");
        let mut l = vec![phone("A")];
        add(&mut l, "192.168.1.9:5555");
        add(&mut l, ADDR);
        assert_eq!(l[0], phone("A"));
        assert_eq!(l.len(), 2);
    }

    #[test]
    fn slows_down() {
        assert_eq!(wait(0), Duration::ZERO);
        assert!(wait(3) < wait(30));
    }

    #[tokio::test]
    async fn never_dials_the_internet() {
        assert!(!answers("8.8.8.8:53").await);
        assert!(!answers("not an address").await);
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        assert!(answers(&l.local_addr().unwrap().to_string()).await);
    }
}
