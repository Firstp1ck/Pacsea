//! Address-family preference shared by Pacsea's HTTP clients and curl calls.
//!
//! Some networks reach a host over one address family only. For example, a host
//! may refuse TLS on IPv4 while IPv6 works. `getaddrinfo` can still list IPv4
//! first (through `/etc/gai.conf`), and reqwest connects in that order. The
//! `network_ip_preference` setting lets Pacsea order or filter resolved
//! addresses so its clients connect the same way other tools do.

use std::fmt;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, LazyLock};

/// What: Address-family policy for Pacsea's outgoing connections.
///
/// Inputs: None (variant parsed from `network_ip_preference` in `settings.conf`).
///
/// Output: Controls address order for reqwest clients and family flags for curl.
///
/// Details:
/// - `System` (default): keep the order the system resolver returns.
/// - `PreferIpv6`: try IPv6 addresses first and fall back to IPv4.
/// - `Ipv6Only`: resolve host names to IPv6 addresses only.
/// - `Ipv4Only`: resolve host names to IPv4 addresses only.
/// - The only-modes act on name resolution (and on curl's family flag). A URL or proxy
///   given as a literal IP address is connected as given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IpPreference {
    /// Keep the system resolver's address order.
    #[default]
    System,
    /// Try IPv6 first, then IPv4.
    PreferIpv6,
    /// Use IPv6 addresses only.
    Ipv6Only,
    /// Use IPv4 addresses only.
    Ipv4Only,
}

impl IpPreference {
    /// What: Parse a `settings.conf` value into an address-family policy.
    ///
    /// Inputs:
    /// - `val`: Raw config value.
    ///
    /// Output:
    /// - `Some(policy)` for a known value, `None` otherwise.
    ///
    /// Details:
    /// - Case-insensitive; `-` is accepted in place of `_`.
    #[must_use]
    pub fn from_config_key(val: &str) -> Option<Self> {
        match val.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "system" | "auto" => Some(Self::System),
            "prefer_ipv6" => Some(Self::PreferIpv6),
            "ipv6_only" | "ipv6" => Some(Self::Ipv6Only),
            "ipv4_only" | "ipv4" => Some(Self::Ipv4Only),
            _ => None,
        }
    }

    /// What: Return the canonical config value for this policy.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `"system"`, `"prefer_ipv6"`, `"ipv6_only"`, or `"ipv4_only"`.
    ///
    /// Details:
    /// - Round-trips through [`IpPreference::from_config_key`].
    #[must_use]
    pub const fn as_config_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::PreferIpv6 => "prefer_ipv6",
            Self::Ipv6Only => "ipv6_only",
            Self::Ipv4Only => "ipv4_only",
        }
    }
}

impl fmt::Display for IpPreference {
    /// What: Render the canonical config value.
    ///
    /// Inputs:
    /// - `f`: Destination formatter.
    ///
    /// Output:
    /// - Standard formatting result.
    ///
    /// Details:
    /// - Same text as [`IpPreference::as_config_key`].
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_config_key())
    }
}

/// Policy read once from `settings.conf`; changing it takes effect after a restart
/// because long-lived clients are built from it at startup.
static CONFIGURED_PREFERENCE: LazyLock<IpPreference> =
    LazyLock::new(|| crate::theme::settings().network_ip_preference);

/// What: Return the address-family policy configured for this process.
///
/// Inputs: None.
///
/// Output:
/// - The `network_ip_preference` value read at first use.
///
/// Details:
/// - Read once so every client and curl call in a session follows the same policy.
#[must_use]
pub fn configured_ip_preference() -> IpPreference {
    *CONFIGURED_PREFERENCE
}

/// What: Order or filter resolved addresses according to a policy.
///
/// Inputs:
/// - `addrs`: Addresses in the order the system resolver returned them.
/// - `preference`: Policy to apply.
///
/// Output:
/// - Addresses to try, in connection order. May be empty for the only-modes.
///
/// Details:
/// - `PreferIpv6` keeps the relative order within each family.
#[must_use]
pub fn order_addresses(addrs: Vec<SocketAddr>, preference: IpPreference) -> Vec<SocketAddr> {
    match preference {
        IpPreference::System => addrs,
        IpPreference::PreferIpv6 => {
            let (mut ordered, ipv4): (Vec<_>, Vec<_>) =
                addrs.into_iter().partition(SocketAddr::is_ipv6);
            ordered.extend(ipv4);
            ordered
        }
        IpPreference::Ipv6Only => addrs.into_iter().filter(SocketAddr::is_ipv6).collect(),
        IpPreference::Ipv4Only => addrs.into_iter().filter(SocketAddr::is_ipv4).collect(),
    }
}

/// What: DNS resolver that applies an [`IpPreference`] to system lookups.
///
/// Inputs:
/// - Constructed by [`apply_ip_preference`].
///
/// Output:
/// - Implements reqwest's resolver contract.
///
/// Details:
/// - Uses the blocking system resolver on tokio's blocking pool, like reqwest's
///   default resolver, so `/etc/hosts` and NSS still apply.
#[derive(Debug)]
struct PreferenceResolver {
    /// Policy applied to every lookup.
    preference: IpPreference,
}

impl reqwest::dns::Resolve for PreferenceResolver {
    /// What: Resolve a host name and apply the configured policy.
    ///
    /// Inputs:
    /// - `name`: Host name to resolve.
    ///
    /// Output:
    /// - Future yielding the ordered addresses, or an actionable error.
    ///
    /// Details:
    /// - An only-mode that leaves no addresses fails with a message naming the setting.
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let preference = self.preference;
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let lookup_host = host.clone();
            let resolved = tokio::task::spawn_blocking(move || {
                (lookup_host.as_str(), 0)
                    .to_socket_addrs()
                    .map(Iterator::collect::<Vec<_>>)
            })
            .await??;
            let ordered = order_addresses(resolved, preference);
            if ordered.is_empty() {
                let error = no_matching_address_error(&host, preference);
                // reqwest's top-level message hides this source error, so log the actionable part.
                tracing::warn!(%host, %preference, "{error}");
                return Err(error.into());
            }
            let addrs: reqwest::dns::Addrs = Box::new(ordered.into_iter());
            Ok(addrs)
        })
    }
}

/// What: Build the error returned when a policy filters out every address.
///
/// Inputs:
/// - `host`: Host that was resolved.
/// - `preference`: Policy that removed all addresses.
///
/// Output:
/// - I/O error naming the host, the missing family, and the setting to change.
///
/// Details:
/// - Only the only-modes can produce an empty list.
fn no_matching_address_error(host: &str, preference: IpPreference) -> std::io::Error {
    let family = match preference {
        IpPreference::Ipv4Only => "IPv4",
        _ => "IPv6",
    };
    std::io::Error::new(
        std::io::ErrorKind::AddrNotAvailable,
        format!(
            "{host} has no {family} address, but network_ip_preference = {preference}; \
             set it to system or prefer_ipv6 in settings.conf"
        ),
    )
}

/// What: Apply an address-family policy to a reqwest client builder.
///
/// Inputs:
/// - `builder`: Client builder to configure.
/// - `preference`: Policy to apply.
///
/// Output:
/// - The builder, with a custom resolver unless the policy is `System`.
///
/// Details:
/// - `System` leaves reqwest's default resolver in place, so behavior is unchanged.
pub fn apply_ip_preference(
    builder: reqwest::ClientBuilder,
    preference: IpPreference,
) -> reqwest::ClientBuilder {
    if preference == IpPreference::System {
        return builder;
    }
    builder.dns_resolver(Arc::new(PreferenceResolver { preference }))
}

/// What: Return the curl flag that enforces an address-family policy.
///
/// Inputs:
/// - `preference`: Policy to apply.
///
/// Output:
/// - `Some("--ipv4")` or `Some("--ipv6")` for the only-modes, `None` otherwise.
///
/// Details:
/// - curl already falls back between families on its own, so `PreferIpv6` adds no flag.
#[must_use]
pub const fn curl_ip_flag(preference: IpPreference) -> Option<&'static str> {
    match preference {
        IpPreference::Ipv4Only => Some("--ipv4"),
        IpPreference::Ipv6Only => Some("--ipv6"),
        IpPreference::System | IpPreference::PreferIpv6 => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::dns::Resolve;
    use std::str::FromStr;

    /// What: Build a fixed mixed-family address list.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - IPv4, IPv6, IPv4, IPv6 addresses in that order.
    ///
    /// Details:
    /// - Mirrors a resolver that lists IPv4 first (as `/etc/gai.conf` can force).
    fn mixed_addresses() -> Vec<SocketAddr> {
        [
            "192.0.2.1:443",
            "[2001:db8::1]:443",
            "192.0.2.2:443",
            "[2001:db8::2]:443",
        ]
        .into_iter()
        .map(|addr| SocketAddr::from_str(addr).expect("valid test address"))
        .collect()
    }

    /// What: Resolve a name with a given policy through the reqwest resolver.
    ///
    /// Inputs:
    /// - `host`: Host or IP literal to resolve.
    /// - `preference`: Policy to apply.
    ///
    /// Output:
    /// - Resolved addresses, or the error text.
    ///
    /// Details:
    /// - IP literals resolve without DNS, keeping the test independent of the machine.
    async fn resolve_with(host: &str, preference: IpPreference) -> Result<Vec<SocketAddr>, String> {
        let resolver = PreferenceResolver { preference };
        let name = reqwest::dns::Name::from_str(host).expect("valid host name");
        resolver
            .resolve(name)
            .await
            .map(Iterator::collect)
            .map_err(|error| error.to_string())
    }

    #[test]
    fn config_keys_round_trip() {
        for preference in [
            IpPreference::System,
            IpPreference::PreferIpv6,
            IpPreference::Ipv6Only,
            IpPreference::Ipv4Only,
        ] {
            assert_eq!(
                IpPreference::from_config_key(preference.as_config_key()),
                Some(preference)
            );
        }
        assert_eq!(
            IpPreference::from_config_key(" Prefer-IPv6 "),
            Some(IpPreference::PreferIpv6)
        );
        assert_eq!(IpPreference::from_config_key("ipv5"), None);
    }

    #[test]
    fn system_keeps_resolver_order() {
        assert_eq!(
            order_addresses(mixed_addresses(), IpPreference::System),
            mixed_addresses()
        );
    }

    #[test]
    fn prefer_ipv6_moves_ipv6_first_and_keeps_ipv4_fallback() {
        let ordered: Vec<String> = order_addresses(mixed_addresses(), IpPreference::PreferIpv6)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            ordered,
            [
                "[2001:db8::1]:443",
                "[2001:db8::2]:443",
                "192.0.2.1:443",
                "192.0.2.2:443"
            ]
        );
    }

    #[test]
    fn only_modes_drop_the_other_family() {
        assert!(
            order_addresses(mixed_addresses(), IpPreference::Ipv6Only)
                .iter()
                .all(SocketAddr::is_ipv6)
        );
        assert!(
            order_addresses(mixed_addresses(), IpPreference::Ipv4Only)
                .iter()
                .all(SocketAddr::is_ipv4)
        );
        assert_eq!(
            order_addresses(mixed_addresses(), IpPreference::Ipv4Only).len(),
            2
        );
    }

    #[test]
    fn curl_flags_match_only_modes() {
        assert_eq!(curl_ip_flag(IpPreference::System), None);
        assert_eq!(curl_ip_flag(IpPreference::PreferIpv6), None);
        assert_eq!(curl_ip_flag(IpPreference::Ipv6Only), Some("--ipv6"));
        assert_eq!(curl_ip_flag(IpPreference::Ipv4Only), Some("--ipv4"));
    }

    #[tokio::test]
    async fn resolver_returns_matching_family() {
        assert_eq!(
            resolve_with("127.0.0.1", IpPreference::Ipv4Only).await,
            Ok(vec![SocketAddr::from_str("127.0.0.1:0").expect("valid")])
        );
        assert_eq!(
            resolve_with("::1", IpPreference::PreferIpv6).await,
            Ok(vec![SocketAddr::from_str("[::1]:0").expect("valid")])
        );
    }

    #[tokio::test]
    async fn resolver_reports_setting_when_family_is_missing() {
        let error = resolve_with("127.0.0.1", IpPreference::Ipv6Only)
            .await
            .expect_err("IPv4 literal has no IPv6 address");
        assert!(error.contains("no IPv6 address"), "{error}");
        assert!(error.contains("network_ip_preference"), "{error}");
    }
}
