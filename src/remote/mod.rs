pub mod transcript;
pub mod runner;
pub mod auth;

pub mod api;
pub mod desktop;
pub mod pty;
pub use runner::SessionControl;

pub fn ipv4_addresses() -> Vec<std::net::Ipv4Addr> {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    static CACHE: OnceLock<Mutex<(Option<Instant>, Vec<std::net::Ipv4Addr>)>> = OnceLock::new();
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
        if let Ok(output) = command.args(["-NoProfile", "-NonInteractive", "-Command", "Get-NetIPAddress -AddressFamily IPv4 | ForEach-Object { $_.IPAddress }"]).output()
        {
            if output.status.success() {
                let mut cache = CACHE.get().unwrap().lock().unwrap();
                cache.1 = String::from_utf8_lossy(&output.stdout).lines()
                    .filter_map(|line| line.trim().parse::<std::net::Ipv4Addr>().ok())
                    .filter(|ip| !ip.is_loopback() && !ip.is_unspecified()).collect();
                cache.1.sort_unstable();
                cache.1.dedup();
            }
        }
        });
    }
    cache.1.clone()
}
