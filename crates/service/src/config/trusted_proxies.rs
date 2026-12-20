//! Reverse proxies trusted to name the client address in `X-Forwarded-For`.

use std::net::IpAddr;

use ipnet::IpNet;

/// Reverse proxies whose `X-Forwarded-For` is trusted, as addresses and CIDR ranges.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrustedProxies(Vec<IpNet>);

/// Loopback and the private ranges: where a reverse proxy on the same host, in a container
/// network or on the LAN connects from. A peer on a public address is never among them.
pub const DEFAULT_TRUSTED_PROXIES: [&str; 6] = [
    "127.0.0.0/8",
    "::1/128",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "fc00::/7",
];

impl TrustedProxies {
    /// The list used when none is configured.
    pub fn private_networks() -> Self {
        Self(
            DEFAULT_TRUSTED_PROXIES
                .iter()
                .map(|net| net.parse().expect("valid CIDR literal"))
                .collect(),
        )
    }

    pub fn parse(entries: &[String]) -> anyhow::Result<Self> {
        entries
            .iter()
            .map(|entry| {
                entry
                    .parse::<IpNet>()
                    .or_else(|_| entry.parse::<IpAddr>().map(IpNet::from))
                    .map_err(|_| {
                        anyhow::anyhow!(
                            "server.trusted-proxies: {entry:?} is not an IP address or CIDR range"
                        )
                    })
            })
            .collect::<anyhow::Result<Vec<_>>>()
            .map(Self)
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|net| net.contains(&ip))
    }
}
