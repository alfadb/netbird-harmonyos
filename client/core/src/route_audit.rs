//! Bounded diagnostic formatting for accepted management route rows.

use crate::network_map::ManagedRoute;

const OPAQUE_FIELD_MAX: usize = 96;

/// Format one accepted map route while its management identity and policy
/// fields are still available. The `network=` fragment is family-aware
/// (`config::Route::Display`): IPv4 text is byte-identical to the
/// pre-dual-family rendering, IPv6 renders as `addr/len`. Opaque strings are
/// escaped and capped so a malformed server value cannot create an
/// unbounded/multiline log record.
pub fn managed_route_line(serial: u64, index: usize, total: usize, route: &ManagedRoute) -> String {
    let id = bounded_opaque(&route.id);
    let net_id = bounded_opaque(&route.net_id);
    let peer = bounded_opaque(&route.peer);
    format!(
        "N6_ROUTE_MAP|serial={serial}|index={index}|total={total}|id={id}|net_id={net_id}|network={}|peer={peer}|metric={}|network_type={}|masquerade={}|keep_route={}|skip_auto_apply={}",
        route.network, route.metric, route.network_type, route.masquerade, route.keep_route,
        route.skip_auto_apply,
    )
}

/// Format one `::/0` row REJECTED before selection because its v4/v6 exit pair
/// does not hold (design §3.4 S2): `net=` is the original NetID, `network=` the
/// original prefix (`config::Route::Display`, family-aware) and `reason=` one of
/// `no-base` / `base-not-default` / `ambiguous`. The original row is diagnosed
/// here only — it never reaches selection, WG or the platform.
pub fn pair_reject_line(net_id: &str, network: &crate::config::Route, reason: &str) -> String {
    format!(
        "N6_ROUTE_MAP|pair-reject|net={}|network={network}|reason={reason}",
        bounded_opaque(net_id),
    )
}

/// Format a post-arbitration pair repair (`pair-fix`): the `-v6` partner's
/// effective selection was forced from `from` to the base's `to` (`selected` /
/// `deselected`), with the BASE NetID as the pair identity.
pub fn pair_fix_line(base: &str, from: &str, to: &str) -> String {
    format!("N6_ROUTE_MAP|pair-fix|net={}|from={from}|to={to}", bounded_opaque(base))
}

fn bounded_opaque(value: &str) -> String {
    const MARKER: &str = "~truncated";
    const VALUE_MAX: usize = OPAQUE_FIELD_MAX - MARKER.len();
    let mut escaped = String::with_capacity(value.len().min(OPAQUE_FIELD_MAX));
    let mut truncated = false;
    for byte in value.bytes() {
        let token = if byte.is_ascii_alphanumeric()
            || matches!(byte, b'.' | b'_' | b'-' | b'/' | b'+' | b'=')
        {
            let mut token = String::with_capacity(1);
            token.push(byte as char);
            token
        } else {
            format!("%{byte:02X}")
        };
        if escaped.len() + token.len() > VALUE_MAX {
            truncated = true;
            break;
        }
        escaped.push_str(&token);
    }
    if !truncated && escaped.len() < value.len() {
        truncated = true;
    }
    if truncated {
        escaped.push_str(MARKER);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config, network_map::ManagedRoute};

    fn route(id: &str, peer: &str) -> ManagedRoute {
        ManagedRoute {
            id: id.into(),
            network: config::Route::new_v4([192, 168, 50, 0], 24).expect("valid v4 prefix"),
            domains: vec![],
            net_id: "net-lan".into(),
            network_type: 1,
            peer: peer.into(),
            metric: 10,
            masquerade: true,
            keep_route: true,
            skip_auto_apply: false,
        }
    }

    fn v6_route(id: &str) -> ManagedRoute {
        ManagedRoute {
            id: id.into(),
            network: config::Route::new_v6(
                "fd00:1234:5678:9abc::".parse::<std::net::Ipv6Addr>().expect("v6 literal").octets(),
                64,
            )
            .expect("valid v6 prefix"),
            ..route(id, "peer-a")
        }
    }

    #[test]
    fn accepted_rows_distinguish_route_ids_and_router_keys() {
        let first = managed_route_line(71, 0, 2, &route("route-a", "FyLw4PSBg1hjr+9/x0="));
        let second = managed_route_line(71, 1, 2, &route("route-b", "FyLw4PSBg1hjr+9/x0="));
        let other_peer = managed_route_line(71, 1, 2, &route("route-b", "another-router"));

        assert!(first.contains("serial=71|index=0|total=2|id=route-a|net_id=net-lan"));
        assert!(first.contains("network=192.168.50.0/24|peer=FyLw4PSBg1hjr+9/x0="));
        assert!(first.contains(
            "metric=10|network_type=1|masquerade=true|keep_route=true|skip_auto_apply=false"
        ));
        assert_ne!(
            first, second,
            "same prefix/router with different route IDs must remain distinct"
        );
        assert_ne!(
            second, other_peer,
            "same route ID/prefix with another router must remain distinct"
        );
    }

    #[test]
    fn opaque_values_escape_delimiters_and_mark_bounded_truncation() {
        let escaped = bounded_opaque("route|one\nnext");
        assert_eq!(escaped, "route%7Cone%0Anext");

        let long = bounded_opaque(&"x".repeat(4096));
        assert_eq!(long.len(), OPAQUE_FIELD_MAX);
        assert!(long.ends_with("~truncated"));

        let line = managed_route_line(1, 0, 1, &route(&"i".repeat(4096), &"k".repeat(4096)));
        assert!(
            line.len() < 1024,
            "phone_log cap is 1024 characters: {}",
            line.len()
        );
        assert!(line.contains(&format!("id={}", bounded_opaque(&"i".repeat(4096)))));
        assert!(line.contains(&format!("peer={}", bounded_opaque(&"k".repeat(4096)))));
    }

    /// S0 dual-family rendering: an IPv6 row carries real IPv6 text (never a
    /// `0.0.0.0/0` stand-in), while the IPv4 row stays byte-identical to the
    /// pre-dual-family line (H3 mechanical evidence: this is the v4 baseline).
    #[test]
    fn route_rows_render_by_family_and_v4_rows_stay_byte_identical() {
        let v4 = managed_route_line(9, 0, 2, &route("route-a", "peer-a"));
        assert_eq!(
            v4,
            "N6_ROUTE_MAP|serial=9|index=0|total=2|id=route-a|net_id=net-lan|network=192.168.50.0/24|peer=peer-a|metric=10|network_type=1|masquerade=true|keep_route=true|skip_auto_apply=false"
        );

        let v6 = managed_route_line(9, 1, 2, &v6_route("route-v6"));
        assert_eq!(
            v6,
            "N6_ROUTE_MAP|serial=9|index=1|total=2|id=route-v6|net_id=net-lan|network=fd00:1234:5678:9abc::/64|peer=peer-a|metric=10|network_type=1|masquerade=true|keep_route=true|skip_auto_apply=false"
        );
    }

    /// S2: the orphan/ambiguous `::/0` rejection keeps the ORIGINAL row in the
    /// diagnostic (`net=`, `network=`, `reason=`), and the post-arbitration
    /// pair repair names the base with its `from`/`to` verdicts.
    #[test]
    fn pair_rejects_and_repairs_render_the_original_identity() {
        let orphan = config::Route::new_v6([0u8; 16], 0).expect("::/0");
        assert_eq!(
            pair_reject_line("ghost-v6", &orphan, "no-base"),
            "N6_ROUTE_MAP|pair-reject|net=ghost-v6|network=::/0|reason=no-base"
        );
        assert_eq!(
            pair_reject_line("a-v6-v6", &orphan, "ambiguous"),
            "N6_ROUTE_MAP|pair-reject|net=a-v6-v6|network=::/0|reason=ambiguous"
        );
        assert_eq!(
            pair_reject_line("lan-v6", &orphan, "base-not-default"),
            "N6_ROUTE_MAP|pair-reject|net=lan-v6|network=::/0|reason=base-not-default"
        );
        assert_eq!(
            pair_fix_line("net-d", "selected", "deselected"),
            "N6_ROUTE_MAP|pair-fix|net=net-d|from=selected|to=deselected"
        );

        // Opaque NetIDs stay escaped and bounded like every other route line.
        let evil = pair_reject_line("bad|net\nnext", &orphan, "no-base");
        assert!(evil.contains("net=bad%7Cnet%0Anext|"), "{evil}");
        let long = pair_fix_line(&"x".repeat(4096), "selected", "deselected");
        assert!(long.len() < 1024, "phone_log cap: {}", long.len());
    }
}
