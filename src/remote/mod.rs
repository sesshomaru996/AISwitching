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

type Addresses = Vec<(Network, std::net::IpAddr)>;

fn detect_addresses() -> Addresses {
    let shell = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = std::process::Command::new(shell);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let Ok(output) = command.args(["-NoProfile", "-NonInteractive", "-Command", r#"
        foreach ($nic in [System.Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces()) {
            if ($nic.OperationalStatus -ne 'Up') { continue }
            $kind = if ($nic.Name -like '*Tailscale*' -or $nic.Description -like '*Tailscale*') { 'TS' }
                elseif ($nic.Name -like 'vEthernet*') { 'VIRTUAL' } else { 'NIC' }
            foreach ($ip in $nic.GetIPProperties().UnicastAddresses) {
                if ($ip.DuplicateAddressDetectionState -eq 'Preferred') { "$kind $($ip.Address)" }
            }
        }"#]).output() else { return Vec::new() };
    let mut addresses: Addresses = String::from_utf8_lossy(&output.stdout).lines()
        .filter_map(endpoint).collect();
    addresses.sort_unstable();
    addresses.dedup();
    addresses
}

pub fn endpoints(bound: std::net::SocketAddr, ctx: &eframe::egui::Context)
    -> Option<Vec<(Network, std::net::SocketAddr)>>
{
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    static CACHE: OnceLock<Mutex<(Option<Instant>, Option<Addresses>)>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(|| Mutex::new((None, None))).lock().unwrap();
    if cache.0.is_none_or(|at| at.elapsed() >= Duration::from_secs(30)) {
        cache.0 = Some(Instant::now());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let addresses = detect_addresses();
            CACHE.get().unwrap().lock().unwrap().1 = Some(addresses);
            ctx.request_repaint();
        });
    }
    let addresses = cache.1.as_ref()?;
    Some(listener_addresses(bound, addresses))
}

fn listener_addresses(bound: std::net::SocketAddr, addresses: &Addresses) -> Vec<(Network, std::net::SocketAddr)> {
    if !bound.ip().is_unspecified() {
        let kind = addresses.iter().find(|(_, ip)| *ip == bound.ip()).map_or(Network::Other, |(kind, _)| *kind);
        return vec![(kind, bound)];
    }
    addresses.iter().filter(|(_, ip)| ip.is_ipv4() == bound.is_ipv4())
        .map(|(kind, ip)| (*kind, std::net::SocketAddr::new(*ip, bound.port()))).collect()
}

#[cfg(test)]
mod network_tests {
    use super::*;

    #[test]
    fn lan_works_without_tailscale_and_respects_bind() {
        let lan = vec![endpoint("NIC 192.168.1.159").unwrap()];
        let results = listener_addresses("0.0.0.0:8787".parse().unwrap(), &lan);
        assert!(matches!(results.as_slice(), [(Network::Lan, addr)] if addr.to_string() == "192.168.1.159:8787"));
        let local = "127.0.0.1:8787".parse().unwrap();
        assert!(listener_addresses(local, &lan) == vec![(Network::Other, local)]);
    }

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
