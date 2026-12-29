use std::net::{IpAddr, Ipv4Addr};

// Private, local and reserved ranges have no location, and asking about them
// still uses a lookup, so these are not sent.
const NOT_PUBLIC_V4: &[([u8; 4], u32)] = &[
    ([0, 0, 0, 0], 8),
    ([10, 0, 0, 0], 8),
    ([100, 64, 0, 0], 10),
    ([127, 0, 0, 0], 8),
    ([169, 254, 0, 0], 16),
    ([172, 16, 0, 0], 12),
    ([192, 168, 0, 0], 16),
    ([192, 0, 0, 0], 24),
    ([192, 0, 2, 0], 24),
    ([198, 18, 0, 0], 15),
    ([198, 51, 100, 0], 24),
    ([203, 0, 113, 0], 24),
    ([224, 0, 0, 0], 4),
    ([240, 0, 0, 0], 4),
];

const NOT_PUBLIC_V6: &[(u128, u32)] = &[
    (0, 128),                  // ::
    (1, 128),                  // ::1
    (0x0064_ff9b << 96, 96),   // 64:ff9b::/96
    (0x2001_0db8 << 96, 32),   // 2001:db8::/32
    (0xfc00 << 112, 7),        // fc00::/7
    (0xfe80 << 112, 10),       // fe80::/10
    (0xff00 << 112, 8),        // ff00::/8
];

/// The address in plain form if it is public.
pub(crate) fn public(ip: IpAddr) -> Option<IpAddr> {
    // An IPv4 address written as IPv6 is looked up as IPv4.
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    };
    let reserved = match ip {
        IpAddr::V4(v4) => NOT_PUBLIC_V4.iter().any(|&(network, bits)| {
            (u32::from(v4) ^ u32::from_be_bytes(network)) >> (32 - bits) == 0
        }),
        IpAddr::V6(v6) => NOT_PUBLIC_V6
            .iter()
            .any(|&(network, bits)| (u128::from(v6) ^ network) >> (128 - bits) == 0),
    };
    (!reserved).then_some(ip)
}

/// Reads one entry of a forwarding header: an address, perhaps with a port,
/// brackets or a zone ID.
pub(crate) fn parse(value: &str) -> Option<IpAddr> {
    let mut text = value.trim();
    if text.len() > 100 {
        return None;
    }
    if let Some(rest) = text.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        if !(after.is_empty() || after.strip_prefix(':').is_some_and(is_port)) {
            return None;
        }
        text = inside;
    } else if text.matches(':').count() == 1 {
        let (host, port) = text.split_once(':')?;
        if !is_port(port) {
            return None;
        }
        text = host;
    }
    let (text, _zone) = text.split_once('%').unwrap_or((text, ""));
    text.parse().ok()
}

fn is_port(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// What the cache is keyed by: IPv4 addresses one by one, IPv6 addresses by
/// their /64, the block one connection usually gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    V4(Ipv4Addr),
    V6([u16; 4]),
}

impl Key {
    pub(crate) fn of(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(v4) => Key::V4(v4),
            IpAddr::V6(v6) => {
                let s = v6.segments();
                Key::V6([s[0], s[1], s[2], s[3]])
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(value: &str) -> Option<String> {
        parse(value).and_then(public).map(|ip| ip.to_string())
    }

    #[test]
    fn ports_brackets_zones_and_mapped_forms() {
        for (sent, ip) in [
            ("91.0.0.1:5555", "91.0.0.1"),
            ("[2a02:8100::1]:443", "2a02:8100::1"),
            (" 2a02:8100::2%eth0 ", "2a02:8100::2"),
            ("::ffff:5b00:1", "91.0.0.1"),
            ("::FFFF:5B00:0002", "91.0.0.2"),
            ("0:0:0:0:0:ffff:5b00:3", "91.0.0.3"),
            ("0000:0000:0000:0000:0000:ffff:91.0.0.4", "91.0.0.4"),
            ("[::ffff:91.0.0.5]:443", "91.0.0.5"),
        ] {
            assert_eq!(read(sent).as_deref(), Some(ip), "{sent}");
        }
    }

    #[test]
    fn private_reserved_and_unreadable() {
        for sent in [
            "",
            "garbage",
            "127.1",
            "91.0.0.1:x",
            "[91.0.0.1]x",
            "0.0.0.1",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.1.1",
            "172.31.255.255",
            "192.168.1.5",
            "192.0.0.1",
            "192.0.2.1",
            "198.19.0.1",
            "198.51.100.7",
            "203.0.113.9",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "64:ff9b::5b00:1",
            "2001:db8::1",
            "fd00::1",
            "fe80::1%eth0",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:a00:1",
        ] {
            assert_eq!(read(sent), None, "{sent}");
        }
        for sent in ["91.0.0.1", "100.128.0.1", "172.32.0.1", "2a02:8100::1"] {
            assert!(read(sent).is_some(), "{sent}");
        }
    }
}
