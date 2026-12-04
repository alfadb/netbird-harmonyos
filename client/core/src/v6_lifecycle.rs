// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! # v6_lifecycle — S1-b IPv6 generation bookkeeping + the ONE tunnel-MTU rule
//!
//! Pure logic only (no I/O, no device state): the v6-data-plane STATE lives in
//! [`crate::wg_device::WgDevice`] (design §3.3 item 0), while everything that
//! can be decided from the network map alone lives here so it can be unit
//! tested without a TUN or a socket:
//!
//! - [`effective_tunnel_mtu`] — the SINGLE tunnel-MTU selection both sides
//!   must use (T0 Q9 / design §3.3 item 5). The shell's `selectTunnelMtu`
//!   (`NetBirdVpnConfig.ets:108-119`) is the reference: a usable ANNOUNCED
//!   value wins over the base value; an absent / malformed / out-of-envelope
//!   announcement falls back to the base. The core-side parse-time `mtu` is
//!   the "local" input of the same rule.
//! - [`V6GenerationTracker`] — the connector-side generation allocator /
//!   receipt bookkeeping: one generation per desired v6 configuration, never
//!   reused, monotonic; a stale receipt can never activate a newer or already
//!   retired generation (the device enforces the final gate, this tracker
//!   decides when to BEGIN a generation and when to RETIRE one).
//! - The two `N6_*` line formats the connector (not the device) emits:
//!   `N6_TUNNEL_MTU|…` and `N6_WG_DEVICE|v6-gen|skip|…`.
//!
//! **Off-state neutrality (H3)**: with no v6 candidate (`NetworkMap.own_v6`
//! absent — today's production reality until the capability bit is opened in
//! S4) the tracker starts no generation, retires nothing and the connector
//! emits no new line. The MTU line is only ever emitted when a v6 candidate
//! exists, so a pre-v6 connection's log stream is byte-identical.

use std::net::Ipv6Addr;

use crate::config::{DEFAULT_MTU, MTU_MAX, MTU_MIN};

// ---------------------------------------------------------------------------
// MTU (design §3.3 item 5 / T0 Q9 / D8)
// ---------------------------------------------------------------------------

/// IPv6 effective-generation floor: an applied v6 generation requires an
/// effective tunnel MTU of at least 1280 (IPv6 minimum link MTU, RFC 8200
/// §5). The IPv4 envelope below it stays untouched ([`MTU_MIN`] = 576).
pub const V6_MTU_FLOOR: u16 = 1280;

/// A usable announcement was selected (the management map's `PeerConfig.mtu`).
pub const MTU_SOURCE_ANNOUNCED: &str = "announced";
/// No usable announcement; the local/base value stood.
pub const MTU_SOURCE_LOCAL: &str = "local";
/// Neither input was set; `config::DEFAULT_MTU` (1280) stood.
pub const MTU_SOURCE_DEFAULT: &str = "default";

/// The ONE tunnel-MTU selection (design §3.3 item 5).
///
/// Semantics copied item-for-item from the shell's `selectTunnelMtu`
/// (`NetBirdVpnConfig.ets:108-119`):
///
/// 1. an ANNOUNCED value that is a usable integer inside `[MTU_MIN, MTU_MAX]`
///    wins over the base value — the announcement is selected even when it
///    equals the base (the value in force is the announced one either way);
/// 2. an absent announcement (`None`), an out-of-envelope one, or one that
///    cannot be represented (negative / > u32 — the `Option<u32>` boundary)
///    falls back to the BASE value;
/// 3. with no base value either, `config::DEFAULT_MTU` (1280) stands.
///
/// The returned source token names WHERE the value came from:
/// `announced` = the map's announcement, `local` = the base/local value,
/// `default` = `config::DEFAULT_MTU`.
///
/// `local_mtu` is NOT range-checked here: the shell's `baseMtu` is its own
/// template value and `selectTunnelMtu` never re-validates it; the core-side
/// local value comes from [`crate::config`], which already enforces
/// `[MTU_MIN, MTU_MAX]` at parse time. Adding a second gate here would make
/// the two paths disagree on inputs the config parser accepts.
pub fn effective_tunnel_mtu(
    local_mtu: Option<u16>,
    announced_mtu: Option<u32>,
) -> (u16, &'static str) {
    let announced = announced_mtu.filter(|m| {
        u32::from(MTU_MIN) <= *m && *m <= u32::from(MTU_MAX)
    });
    match (announced, local_mtu) {
        (Some(m), _) => (m as u16, MTU_SOURCE_ANNOUNCED),
        (None, Some(m)) => (m, MTU_SOURCE_LOCAL),
        (None, None) => (DEFAULT_MTU, MTU_SOURCE_DEFAULT),
    }
}

/// `N6_TUNNEL_MTU|mtu=<n>|source=<announced|local|default>` — the effective
/// tunnel MTU actually in force, with its provenance. Emitted ONLY when a v6
/// candidate exists (off-state log stream unchanged).
pub fn tunnel_mtu_line(mtu: u16, source: &str) -> String {
    format!("N6_TUNNEL_MTU|mtu={mtu}|source={source}")
}

/// `N6_WG_DEVICE|v6-gen|skip|reason=mtu-below-floor|mtu=<n>|source=<…>` —
/// the effective MTU is below [`V6_MTU_FLOOR`]: per D8 the MTU is KEPT as it
/// is (never clamped) and only IPv4 runs; no v6 generation is begun.
pub fn v6_gen_skip_line(mtu: u16, source: &str) -> String {
    format!("N6_WG_DEVICE|v6-gen|skip|reason=mtu-below-floor|mtu={mtu}|source={source}")
}

// ---------------------------------------------------------------------------
// generation tracker
// ---------------------------------------------------------------------------

/// Retire reason tokens (they ride `N6_WG_DEVICE|v6-gen|retire|…|reason=<…>`).
/// A new full network map withdrew `own_v6`.
pub const V6_RETIRE_WITHDRAWN: &str = "v6-withdrawn";
/// The effective tunnel MTU fell below [`V6_MTU_FLOOR`].
pub const V6_RETIRE_MTU_FLOOR: &str = "mtu-below-floor";
/// The platform rejected the v6 configuration (H4 full fallback).
pub const V6_RETIRE_PLATFORM_REJECTED: &str = "platform-rejected";
/// The user turned the IPv6 overlay switch OFF on the live connection
/// (S4 runtime toggle, design §3.6: withdraw the declaration FIRST).
pub const V6_RETIRE_USER_DISABLED: &str = "user-disabled";
/// The VPN generation is being destroyed (connector stop).
pub const V6_RETIRE_VPN_DESTROY: &str = "vpn-destroy";
/// The platform VPN is being recreated (the shell's apply-set ACK is the
/// connector-visible recreate entry point).
pub const V6_RETIRE_VPN_RECREATE: &str = "vpn-recreate";

/// The v6 half of `desired_cfg` — our own overlay interface address + prefix
/// from `NetworkMap.own_v6`. Host bits are preserved (the shell's
/// `LinkAddress` needs the host address; `own_v6_cidr` is the masked twin).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V6Candidate {
    pub addr: Ipv6Addr,
    pub prefix_len: u8,
}

impl V6Candidate {
    pub fn from_map(own_v6: Option<(Ipv6Addr, u8)>) -> Option<Self> {
        own_v6.map(|(addr, prefix_len)| V6Candidate { addr, prefix_len })
    }
}

// ---------------------------------------------------------------------------
// the S3 `desired_cfg` gate (design §3.3 item 0 / §3.5 item 1)
// ---------------------------------------------------------------------------

/// The POLICY half of the S3 `desired_cfg`: only the product IPv6 switch
/// (design §3.6 / §7 D2 — omitted in the config = `true` = OFF).
///
/// Kept as a narrow value so the four-condition [`desired_v6`] rule can be
/// unit-tested without building a whole config document; both
/// [`crate::config::ClientConfig`] and the connector start config project onto
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V6Policy {
    /// `true` = IPv6 overlay OFF (the omitted-config default).
    pub disable_ipv6: bool,
}

impl V6Policy {
    /// The product default: IPv6 overlay OFF (T0 D2).
    pub const DEFAULT: V6Policy = V6Policy { disable_ipv6: true };

    pub fn from_flag(disable_ipv6: bool) -> Self {
        Self { disable_ipv6 }
    }

    /// Project the local config document's flag
    /// ([`crate::config::ClientConfig::disable_ipv6`]).
    pub fn from_client_config(cfg: &crate::config::ClientConfig) -> Self {
        Self::from_flag(cfg.disable_ipv6)
    }
}

/// The S3 `desired_cfg` v6 half (design §3.3 item 0 / §3.5 item 1): the
/// interface address + prefix that the shell may submit, or `None` when
/// `desired_cfg` carries no v6.
///
/// The four conditions are ALL required:
/// 1. `map.own_v6` exists (management delivered a usable `address_v6`);
/// 2. the product switch is ON (`!cfg.disable_ipv6`);
/// 3. the effective tunnel MTU is at least [`V6_MTU_FLOOR`] (the ONE
///    [`effective_tunnel_mtu`] rule, so core and shell agree on the value);
/// 4. the platform has not rejected v6 on this connection
///    ([`V6GenerationTracker::no_retry`], H4).
///
/// Host bits are PRESERVED (the shell `LinkAddress` needs the host address;
/// [`crate::network_map::NetworkMap::own_v6_cidr`] is the masked twin). This
/// is a pure read: it never allocates a generation or touches device state —
/// [`V6GenerationTracker::on_map`] does that, and the caller feeds it THIS
/// function's verdict.
pub fn desired_v6(
    map: &crate::network_map::NetworkMap,
    cfg: &V6Policy,
    tracker: &V6GenerationTracker,
) -> Option<(Ipv6Addr, u8)> {
    let own = map.own_v6?;
    if cfg.disable_ipv6 || tracker.no_retry() {
        return None;
    }
    let announced = map
        .peer
        .as_ref()
        .and_then(|peer| peer.mtu)
        .and_then(|mtu| u32::try_from(mtu).ok());
    let mtu = effective_tunnel_mtu(None, announced);
    if mtu.0 < V6_MTU_FLOOR {
        return None;
    }
    Some(own)
}

/// What one applied full network map means for the v6 generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct V6MapDecision {
    /// A live generation must be retired first (reason token).
    pub retire: Option<&'static str>,
    /// A NEW generation was allocated and must be begun on the device.
    pub begin: Option<u64>,
    /// The MTU gate refused v6: `(mtu, source)` for the skip line.
    pub skip_mtu: Option<(u16, &'static str)>,
}

/// Connector-side v6 generation allocator + receipt bookkeeping (design
/// §3.3 item 0 / §3.6.1 item 3).
///
/// Contract:
/// - a generation is allocated exactly when the DESIRED v6 configuration
///   first appears or CHANGES (address or prefix); a repeated application of
///   the same candidate — same serial or not — never re-begins (design: "同一
///   serial 的重复应用不重复 begin"; `generation`/`serial` only associate
///   receipts, they never drive rebuilds);
/// - generation numbers are 1-based, monotonically increasing and NEVER
///   reused, including after a retire;
/// - the MTU gate is checked BEFORE the candidate is considered: below
///   [`V6_MTU_FLOOR`] no generation is begun and any live one is retired
///   (D8: keep the MTU, run IPv4 only);
/// - a platform rejection sets [`Self::no_retry`]: this CONNECTION never
///   automatically retries dual-stack (H4); only a new connection may.
#[derive(Debug, Default)]
pub struct V6GenerationTracker {
    /// Last allocated generation (0 = none allocated yet).
    next_gen: u64,
    /// The generation bound to the CURRENT desired v6 configuration (pending
    /// or already confirmed). `None` = no v6 in `desired_cfg`.
    desired: Option<(u64, V6Candidate)>,
    /// The device currently holds a Pending or Active generation — i.e. there
    /// is something a retire would have to act on.
    live: bool,
    /// H4: the platform rejected v6 for this connection; no automatic retry.
    no_retry: bool,
}

impl V6GenerationTracker {
    /// The generation currently bound to the desired v6 configuration (the S3
    /// shell path reads this before submitting, then reports back through
    /// [`crate::connector::ConnectorHandle::platform_v6_receipt`]).
    pub fn generation(&self) -> Option<u64> {
        self.desired.map(|(gen, _)| gen)
    }

    /// H4: did the platform reject the v6 configuration on this connection?
    pub fn no_retry(&self) -> bool {
        self.no_retry
    }

    /// Feed one applied full network map.
    ///
    /// `mtu` is the effective tunnel MTU (see [`effective_tunnel_mtu`]); it is
    /// only consulted when a candidate exists.
    pub fn on_map(
        &mut self,
        candidate: Option<V6Candidate>,
        mtu: (u16, &'static str),
    ) -> V6MapDecision {
        let mut decision = V6MapDecision::default();
        let Some(candidate) = candidate else {
            // `own_v6` withdrawn by a new full map: any live generation dies.
            if self.live {
                self.live = false;
                self.desired = None;
                decision.retire = Some(V6_RETIRE_WITHDRAWN);
            }
            return decision;
        };
        // The v6 floor gate comes FIRST: an unusable MTU means no v6
        // generation may exist, even if the candidate is otherwise fine.
        if mtu.0 < V6_MTU_FLOOR {
            if self.live {
                self.live = false;
                self.desired = None;
                decision.retire = Some(V6_RETIRE_MTU_FLOOR);
            }
            decision.skip_mtu = Some(mtu);
            return decision;
        }
        // H4: the platform already rejected v6 on this connection — the
        // desired configuration stays v4-only, no automatic re-begin.
        if self.no_retry {
            return decision;
        }
        // Same candidate = the same `desired_cfg` v6 half: a repeated map
        // application (equal or newer serial) must not allocate a new
        // generation.
        if let Some((_, previous)) = self.desired {
            if previous == candidate {
                return decision;
            }
        }
        self.next_gen += 1;
        let gen = self.next_gen;
        self.desired = Some((gen, candidate));
        self.live = true;
        decision.begin = Some(gen);
        decision
    }

    /// The platform rejected the v6 configuration (H4: overall fallback to
    /// v4-only, and this connection never automatically retries dual-stack).
    /// Returns the retire call the caller must issue, if a generation is live.
    pub fn on_platform_rejected(&mut self) -> Option<&'static str> {
        self.no_retry = true;
        if self.live {
            self.live = false;
            self.desired = None;
            Some(V6_RETIRE_PLATFORM_REJECTED)
        } else {
            None
        }
    }

    /// A connection-level trigger (VPN generation destroy / recreate) kills
    /// the live generation. Returns whether the device must be told.
    pub fn on_connection_retire(&mut self) -> bool {
        if !self.live {
            return false;
        }
        self.live = false;
        self.desired = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(addr: &str, prefix_len: u8) -> V6Candidate {
        V6Candidate {
            addr: addr.parse().expect("v6 literal"),
            prefix_len,
        }
    }

    // -- the ONE MTU rule, item-for-item against the shell -------------------

    #[test]
    fn effective_tunnel_mtu_prefers_a_usable_announcement() {
        // Valid announcement beats a local value / the default, at both ends
        // of the platform envelope and at the IPv6 floor.
        assert_eq!(effective_tunnel_mtu(Some(1280), Some(1380)), (1380, "announced"));
        assert_eq!(effective_tunnel_mtu(Some(1400), Some(1280)), (1280, "announced"));
        assert_eq!(effective_tunnel_mtu(None, Some(576)), (576, "announced"));
        assert_eq!(effective_tunnel_mtu(None, Some(1500)), (1500, "announced"));
    }

    #[test]
    fn effective_tunnel_mtu_ignores_an_unusable_announcement() {
        // Out-of-envelope announcements fall back exactly like the shell's
        // `selectTunnelMtu` (575 / 1501 / 8192 / 0 all unusable).
        for bad in [0u32, 575, 1501, 8192] {
            assert_eq!(
                effective_tunnel_mtu(Some(1300), Some(bad)),
                (1300, "local"),
                "announced {bad} must fall back to the local value"
            );
            assert_eq!(
                effective_tunnel_mtu(None, Some(bad)),
                (DEFAULT_MTU, "default"),
                "announced {bad} must fall back to the default"
            );
        }
    }

    #[test]
    fn effective_tunnel_mtu_falls_back_local_then_default() {
        assert_eq!(effective_tunnel_mtu(Some(1360), None), (1360, "local"));
        // A local value is NOT re-validated here (the shell's base value is
        // not either; config.rs already enforces the envelope).
        assert_eq!(effective_tunnel_mtu(Some(576), None), (576, "local"));
        assert_eq!(effective_tunnel_mtu(None, None), (DEFAULT_MTU, "default"));
        assert_eq!(effective_tunnel_mtu(None, None), (1280, "default"));
    }

    #[test]
    fn mtu_and_skip_line_formats_are_pinned() {
        assert_eq!(
            tunnel_mtu_line(1380, MTU_SOURCE_ANNOUNCED),
            "N6_TUNNEL_MTU|mtu=1380|source=announced"
        );
        assert_eq!(
            tunnel_mtu_line(1280, MTU_SOURCE_DEFAULT),
            "N6_TUNNEL_MTU|mtu=1280|source=default"
        );
        assert_eq!(
            v6_gen_skip_line(1200, MTU_SOURCE_ANNOUNCED),
            "N6_WG_DEVICE|v6-gen|skip|reason=mtu-below-floor|mtu=1200|source=announced"
        );
    }

    // -- the generation tracker ---------------------------------------------

    const OK_MTU: (u16, &str) = (1380, MTU_SOURCE_ANNOUNCED);

    #[test]
    fn off_state_map_decides_nothing() {
        let mut tracker = V6GenerationTracker::default();
        assert_eq!(tracker.on_map(None, OK_MTU), V6MapDecision::default());
        assert_eq!(tracker.generation(), None);
        assert!(!tracker.no_retry());
        assert!(!tracker.on_connection_retire(), "nothing to retire");
    }

    #[test]
    fn same_candidate_never_rebegins_and_changes_allocate_new_generations() {
        let mut tracker = V6GenerationTracker::default();
        let a = cand("fd2a:85e7:f05b:9218::2", 64);
        assert_eq!(tracker.on_map(Some(a), OK_MTU).begin, Some(1));
        assert_eq!(tracker.generation(), Some(1));

        // Same map re-applied (equal serial or a newer one): no new begin.
        assert_eq!(tracker.on_map(Some(a), OK_MTU), V6MapDecision::default());
        assert_eq!(tracker.generation(), Some(1));

        // Same prefix, different HOST address is a new desired configuration.
        let b = cand("fd2a:85e7:f05b:9218::3", 64);
        assert_eq!(tracker.on_map(Some(b), OK_MTU).begin, Some(2));
        // Prefix change is a new desired configuration too.
        let c = cand("fd2a:85e7:f05b:9218::3", 80);
        assert_eq!(tracker.on_map(Some(c), OK_MTU).begin, Some(3));
        assert_ne!(tracker.generation(), Some(1), "numbers are never reused");
    }

    #[test]
    fn mtu_below_the_floor_skips_and_retires_any_live_generation() {
        let mut tracker = V6GenerationTracker::default();
        let a = cand("fd2a:85e7:f05b:9218::2", 64);
        // Below the floor from the start: skip, never begin.
        let decision = tracker.on_map(Some(a), (1200, MTU_SOURCE_ANNOUNCED));
        assert_eq!(decision.begin, None);
        assert_eq!(decision.retire, None);
        assert_eq!(decision.skip_mtu, Some((1200, MTU_SOURCE_ANNOUNCED)));
        assert_eq!(tracker.generation(), None);

        // Exactly at the floor is allowed.
        assert_eq!(tracker.on_map(Some(a), (V6_MTU_FLOOR, MTU_SOURCE_LOCAL)).begin, Some(1));

        // A live generation is retired when the effective MTU drops.
        let decision = tracker.on_map(Some(a), (1279, MTU_SOURCE_LOCAL));
        assert_eq!(decision.retire, Some(V6_RETIRE_MTU_FLOOR));
        assert_eq!(decision.skip_mtu, Some((1279, MTU_SOURCE_LOCAL)));
        assert_eq!(tracker.generation(), None);

        // ...and the NEXT usable map allocates a FRESH generation.
        assert_eq!(tracker.on_map(Some(a), OK_MTU).begin, Some(2));
    }

    #[test]
    fn withdrawn_candidate_retires_the_live_generation_once() {
        let mut tracker = V6GenerationTracker::default();
        let a = cand("fd2a:85e7:f05b:9218::2", 64);
        assert_eq!(tracker.on_map(Some(a), OK_MTU).begin, Some(1));
        let decision = tracker.on_map(None, OK_MTU);
        assert_eq!(decision.retire, Some(V6_RETIRE_WITHDRAWN));
        assert_eq!(decision.begin, None);
        assert_eq!(tracker.generation(), None);
        // Already retired: a second withdrawal must not re-retire.
        assert_eq!(tracker.on_map(None, OK_MTU), V6MapDecision::default());
    }

    #[test]
    fn platform_rejection_blocks_automatic_retry_for_the_connection() {
        let mut tracker = V6GenerationTracker::default();
        let a = cand("fd2a:85e7:f05b:9218::2", 64);
        assert_eq!(tracker.on_map(Some(a), OK_MTU).begin, Some(1));
        assert_eq!(
            tracker.on_platform_rejected(),
            Some(V6_RETIRE_PLATFORM_REJECTED)
        );
        assert!(tracker.no_retry());
        assert_eq!(tracker.generation(), None);
        // H4: a new/changed candidate on the SAME connection never re-begins.
        let b = cand("fd2a:85e7:f05b:9218::9", 64);
        assert_eq!(tracker.on_map(Some(b), OK_MTU), V6MapDecision::default());
        assert_eq!(tracker.on_map(Some(a), OK_MTU), V6MapDecision::default());
    }

    #[test]
    fn connection_retire_kills_the_live_generation_exactly_once() {
        let mut tracker = V6GenerationTracker::default();
        let a = cand("fd2a:85e7:f05b:9218::2", 64);
        assert_eq!(tracker.on_map(Some(a), OK_MTU).begin, Some(1));
        assert!(tracker.on_connection_retire());
        assert_eq!(tracker.generation(), None);
        assert!(!tracker.on_connection_retire(), "idempotent");
        // A recreate/destroy does NOT arm H4's no-retry rule: the next map
        // may open a new generation (never reusing the old number).
        assert!(!tracker.no_retry());
        assert_eq!(tracker.on_map(Some(a), OK_MTU).begin, Some(2));
    }
}
