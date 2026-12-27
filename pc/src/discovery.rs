//! Cómo encuentra el celular al PC en la red: anuncio mDNS (`_phonemic._udp`)
//! y código QR en la terminal con `phonemic://ip:puerto?fp=…&n=…`.
//!
//! El anuncio lleva la huella del PC: la app la usa para verificar que habla con
//! el PC correcto, igual que con el QR.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};

use anyhow::{Context, Result};
use log::{info, warn};
use mdns_sd::{IfKind, IfPredicate, ServiceDaemon, ServiceInfo};
use phonemic_protocol::{ConnectInfo, MDNS_SERVICE_TYPE, PROTOCOL_VERSION};

/// Interfaces que nunca sirven para hablar con el celular (Docker, VMs, VPN de
/// contenedores…). Anunciarlas haría que la app intente una IP inalcanzable.
pub fn is_virtual_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &["lo", "docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "podman", "cni", "flannel", "zt", "tailscale", "tun", "tap", "wg", "ppp", "proton", "nordlynx"];
    // Nombres de Windows ("vEthernet (WSL)", "VirtualBox Host-Only Network"…).
    const WINDOWS: &[&str] = &["vethernet", "virtualbox", "vmware", "hyper-v", "loopback", "bluetooth", "zerotier", "tailscale", "wireguard", "openvpn", "wintun", "nordlynx", "protonvpn"];
    let lower = name.to_lowercase();
    PREFIXES.iter().any(|p| name.starts_with(p)) || WINDOWS.iter().any(|w| lower.contains(w))
}

/// IPv4 locales útiles, con el nombre de su interfaz.
pub fn local_ipv4() -> Vec<(String, Ipv4Addr)> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out: Vec<(String, Ipv4Addr)> = ifaces
        .into_iter()
        .filter(|i| !is_virtual_interface(&i.name))
        .filter_map(|i| match i.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => Some((i.name, ip)),
            _ => None,
        })
        .collect();
    // Primero las redes domésticas típicas (192.168.x, 10.x), después el resto.
    out.sort_by_key(|(_, ip)| !ip.is_private());
    out.dedup_by_key(|(_, ip)| *ip);
    out
}

/// Anuncio mDNS en marcha. Al soltarlo se retira.
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertiser {
    pub fn start(server_name: &str, port: u16, fingerprint: &str) -> Result<Self> {
        let daemon = ServiceDaemon::new().context("no se pudo iniciar mDNS")?;
        // Solo IPv4 y solo interfaces reales.
        let _ = daemon.disable_interface(IfKind::IPv6);
        let _ = daemon.disable_interface(IfKind::LoopbackV4);
        let _ = daemon.disable_interface(IfKind::Predicate(IfPredicate::new(|i| is_virtual_interface(&i.name))));

        let host = sanitize_label(server_name);
        let mut props = HashMap::new();
        props.insert("fp".to_string(), fingerprint.to_string());
        props.insert("n".to_string(), server_name.to_string());
        props.insert("v".to_string(), PROTOCOL_VERSION.to_string());
        let service = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            server_name,
            &format!("{host}-phonemic.local."),
            (),
            port,
            props,
        )
        .context("datos del anuncio mDNS inválidos")?
        // Las IP se completan solas y se actualizan si cambia la red.
        .enable_addr_auto();
        let fullname = service.get_fullname().to_string();
        daemon.register(service).context("no se pudo anunciar el servicio")?;
        info!("anunciado en la red como \"{server_name}\" ({MDNS_SERVICE_TYPE})");
        Ok(Self { daemon, fullname })
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        if let Ok(rx) = self.daemon.unregister(&self.fullname) {
            // Espera breve para que salga el "adiós" y la app lo quite de la lista.
            let _ = rx.recv_timeout(std::time::Duration::from_millis(500));
        }
        if let Ok(rx) = self.daemon.shutdown() {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(500));
        }
    }
}

/// Etiqueta DNS válida a partir del nombre del PC.
fn sanitize_label(s: &str) -> String {
    let l: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let l = l.trim_matches('-');
    if l.is_empty() { "pc".into() } else { l.chars().take(40).collect() }
}

/// Enlace `phonemic://` para la IP indicada (lo que codifica el QR).
pub fn connect_uri(ip: Ipv4Addr, server_name: &str, port: u16, fingerprint: &str) -> String {
    ConnectInfo {
        host: ip.to_string(),
        port,
        fingerprint: fingerprint.to_string(),
        name: server_name.to_string(),
    }
    .to_uri()
}

/// Imprime el QR de conexión para la primera IP útil y lista las demás.
pub fn print_qr(server_name: &str, port: u16, fingerprint: &str) {
    let ips = local_ipv4();
    let Some((iface, ip)) = ips.first() else {
        warn!("no hay ninguna red activa: el celular solo podrá conectarse por USB");
        return;
    };
    let uri = connect_uri(*ip, server_name, port, fingerprint);
    match qrcode::QrCode::new(uri.as_bytes()) {
        Ok(code) => {
            let art = code
                .render::<qrcode::render::unicode::Dense1x2>()
                .dark_color(qrcode::render::unicode::Dense1x2::Light)
                .light_color(qrcode::render::unicode::Dense1x2::Dark)
                .quiet_zone(true)
                .build();
            eprintln!("\nEscanea con la cámara del celular para configurar PhoneMic por Wi-Fi:\n{art}");
        }
        Err(e) => warn!("no se pudo generar el QR: {e}"),
    }
    eprintln!("  {uri}");
    eprintln!("  IP para escribir a mano: {ip} ({iface})");
    for (iface, ip) in ips.iter().skip(1) {
        eprintln!("  otra red: {ip} ({iface})");
    }
    eprintln!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_interfaces_are_skipped() {
        for n in ["lo", "docker0", "br-21ccb14d0fe2", "veth12ab", "virbr0", "tailscale0", "wg0", "tun0", "proton0", "OpenVPN TAP-Windows6", "vEthernet (WSL)", "VirtualBox Host-Only Network"] {
            assert!(is_virtual_interface(n), "{n}");
        }
        for n in ["enp6s0", "wlan0", "wlp3s0", "enp8s0f4u2", "usb0", "Ethernet", "Wi-Fi"] {
            assert!(!is_virtual_interface(n), "{n}");
        }
    }

    #[test]
    fn labels_are_dns_safe() {
        assert_eq!(sanitize_label("Mi PC de casa"), "mi-pc-de-casa");
        assert_eq!(sanitize_label("ñandú"), "and");
        assert_eq!(sanitize_label("***"), "pc");
    }
}
