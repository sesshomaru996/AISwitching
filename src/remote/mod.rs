pub mod transcript;
pub mod runner;
pub mod auth;
pub mod devices;

pub mod api;
pub mod desktop;
pub mod pty;
mod registry;
pub use runner::SessionControl;

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub enum Network { Tailscale, Lan, Other }

fn endpoint(line: &str) -> Option<(Network, std::net::IpAddr)> {
    let (kind, address) = line.trim().split_once(' ')?;
    let ip = address.parse::<std::net::Ipv4Addr>().ok()?;
    if ip.is_loopback() || ip.is_unspecified() || ip.is_link_local() { return None; }
    let network = if kind == "TS" { Network::Tailscale }
        else if ip.is_private() && kind != "VIRTUAL" { Network::Lan }
        else { Network::Other };
    Some((network, ip.into()))
}

pub fn endpoints(bound: std::net::SocketAddr) -> Vec<(Network, std::net::SocketAddr)> {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    type Addresses = Vec<(Network, std::net::IpAddr)>;
    static CACHE: OnceLock<Mutex<(Option<Instant>, Addresses)>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(|| Mutex::new((None, Vec::new()))).lock().unwrap();
    if cache.0.is_none_or(|at| at.elapsed() >= Duration::from_secs(30)) {
        cache.0 = Some(Instant::now());
        std::thread::spawn(|| {
        let mut command = std::process::Command::new("powershell.exe");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        if let Ok(output) = command.args(["-NoProfile", "-NonInteractive", "-Command", r#"
            Get-NetIPAddress -AddressFamily IPv4 -AddressState Preferred | ForEach-Object {
                $kind = if ($_.InterfaceAlias -like '*Tailscale*') { 'TS' }
                    elseif ($_.InterfaceAlias -like 'vEthernet*') { 'VIRTUAL' } else { 'NIC' }
                "$kind $($_.IPAddress)"
            }"#]).output()
        {
            if output.status.success() {
                let mut cache = CACHE.get().unwrap().lock().unwrap();
                cache.1 = String::from_utf8_lossy(&output.stdout).lines()
                    .filter_map(endpoint).collect();
                cache.1.sort_unstable();
                cache.1.dedup();
            }
        }
        });
    }
    if !bound.ip().is_unspecified() {
        let kind = cache.1.iter().find(|(_, ip)| *ip == bound.ip()).map_or(Network::Other, |(kind, _)| *kind);
        return vec![(kind, bound)];
    }
    cache.1.iter().filter(|(_, ip)| ip.is_ipv4() == bound.is_ipv4())
        .map(|(kind, ip)| (*kind, std::net::SocketAddr::new(*ip, bound.port()))).collect()
}

#[cfg(test)]
mod network_tests {
    use super::*;

    #[test]
    fn classifies_connected_interfaces_without_guessing_from_cgnat() {
        assert!(matches!(endpoint("TS 100.82.0.1"), Some((Network::Tailscale, _))));
        assert!(matches!(endpoint("NIC 100.82.0.1"), Some((Network::Other, _))));
        assert!(matches!(endpoint("NIC 192.168.1.100"), Some((Network::Lan, _))));
        assert!(matches!(endpoint("VIRTUAL 172.21.10.1"), Some((Network::Other, _))));
        assert!(endpoint("NIC 169.254.12.1").is_none());
        assert!(endpoint("NIC 127.0.0.1").is_none());
    }
}
