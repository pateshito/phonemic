//! URI de conexión que muestra el PC como código QR.
//!
//! Formato: `phonemic://<host>:<puerto>?fp=<huella>&n=<nombre>`
//!
//! * `host`: IPv4, nombre o IPv6 entre corchetes (`[fe80::1]`).
//! * `fp`: huella de la clave pública del PC. El celular la compara con la
//!   que recibe en el handshake. Si coincide, el emparejamiento por QR no
//!   necesita confirmar el código de 6 dígitos.
//! * `n`: nombre legible del PC, con codificación porcentual.

use crate::ProtocolError;

const SCHEME: &str = "phonemic://";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectInfo {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub name: String,
}

impl ConnectInfo {
    pub fn to_uri(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!(
            "{SCHEME}{host}:{}?fp={}&n={}",
            self.port,
            percent_encode(&self.fingerprint),
            percent_encode(&self.name)
        )
    }

    pub fn parse(uri: &str) -> Result<Self, ProtocolError> {
        let err = |m: &str| ProtocolError::InvalidUri(m.to_string());
        let rest = uri.strip_prefix(SCHEME).ok_or_else(|| err("falta phonemic://"))?;
        let (authority, query) = rest.split_once('?').unwrap_or((rest, ""));

        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (h, after) = v6.split_once(']').ok_or_else(|| err("IPv6 sin ']'"))?;
            let p = after.strip_prefix(':').ok_or_else(|| err("falta el puerto"))?;
            (h.to_string(), p)
        } else {
            let (h, p) = authority
                .rsplit_once(':')
                .ok_or_else(|| err("falta el puerto"))?;
            (h.to_string(), p)
        };
        if host.is_empty() {
            return Err(err("host vacío"));
        }
        let port: u16 = port.parse().map_err(|_| err("puerto inválido"))?;
        if port == 0 {
            return Err(err("puerto 0"));
        }

        let mut fingerprint = String::new();
        let mut name = String::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let v = percent_decode(v).ok_or_else(|| err("codificación % inválida"))?;
            match k {
                "fp" => fingerprint = v,
                "n" => name = v,
                _ => {} // parámetros desconocidos: compatibilidad hacia adelante
            }
        }
        Ok(Self {
            host,
            port,
            fingerprint,
            name,
        })
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = s.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_ipv4_with_unicode_name() {
        let info = ConnectInfo {
            host: "192.168.1.40".into(),
            port: 47820,
            fingerprint: "a1b2-c3d4-e5f6-0718".into(),
            name: "PC de Lukas & cía".into(),
        };
        let uri = info.to_uri();
        assert!(uri.starts_with("phonemic://192.168.1.40:47820?fp=a1b2-c3d4-e5f6-0718&n="));
        assert!(!uri.contains(' '));
        assert_eq!(ConnectInfo::parse(&uri).unwrap(), info);
    }

    #[test]
    fn roundtrip_ipv6() {
        let info = ConnectInfo {
            host: "fe80::1".into(),
            port: 1234,
            fingerprint: String::new(),
            name: String::new(),
        };
        let uri = info.to_uri();
        assert!(uri.contains("[fe80::1]:1234"));
        assert_eq!(ConnectInfo::parse(&uri).unwrap(), info);
    }

    #[test]
    fn rejects_bad_uris() {
        for bad in [
            "http://1.2.3.4:5",
            "phonemic://1.2.3.4",
            "phonemic://:80",
            "phonemic://1.2.3.4:0",
            "phonemic://1.2.3.4:99999",
            "phonemic://[::1:80",
            "phonemic://h:1?n=%zz",
        ] {
            assert!(ConnectInfo::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ignores_unknown_params() {
        let info = ConnectInfo::parse("phonemic://h:1?x=1&fp=ab&v=2").unwrap();
        assert_eq!(info.fingerprint, "ab");
    }
}
