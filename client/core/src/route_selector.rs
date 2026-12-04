// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! # route_selector — pure NetBird network-route selection state
//!
//! NetBird splits "which of the routes management advertised do we actually
//! install" out of the data plane: [`crate::network_map::ManagedRoute`] rows are
//! reduced to a small selection value. This module is that value for the
//! HarmonyOS client — a plain struct with **no IO**, no locks, no timers, no
//! persistence path and no dependency on the connector. The integration owner
//! keeps the state and calls these functions; nothing here touches a socket, a
//! file or a route table.
//!
//! ## Selection unit: the NetID (HA group), never the physical route
//!
//! A logical network is identified by `ManagedRoute.net_id`. Several routes can
//! carry the same NetID with different `id`/`peer`/`metric` — the high
//! availability candidates of one network (live example: `docs/route-audit.md`
//! records two `net_id=HostInternal` rows for `192.168.50.0/24` with metric 100
//! and 200 on two different peers). Selection is per NetID: selecting or
//! deselecting a network keeps every HA candidate of that network together, and
//! the physical route `id`/`peer` is never part of the selection key.
//!
//! ## Default-on semantics
//!
//! With no persisted preference every known network is selected, and networks
//! that appear in a later map are selected too ("future routes"). Only an
//! explicit per-network deselection — or the global `deselect_all` — turns a
//! network off.
//!
//! ## Upstream parity (pinned evidence)
//!
//! Semantics mirror `netbirdio/netbird` at commit
//! `f5707c348532a4b15ea39fb53264339f6045932c` (2026-10-06):
//! `client/internal/routeselector/routeselector.go` (the selector) and
//! `client/internal/routemanager/selection.go` + `manager.go` (exit-node
//! exclusivity and reconciliation). The points that are easy to get wrong:
//!
//! - `is_selected` consults **only** `deselected_routes` (plus `deselect_all`):
//!   `selected_routes` exists so an explicit user pick is distinguishable from
//!   the default (`has_user_selection`) and so the exit-node pick survives
//!   restarts. "Unknown" NetIDs are therefore selected by default.
//! - **Conflicting state** (an ID in both `selected_routes` and
//!   `deselected_routes`) is only possible from hand-written/stale state —
//!   every mutation deletes the ID from the other set. Upstream resolves it as
//!   *deselected wins* (`isSelectedLocked`: `deselectedAll || deselected[ID]`;
//!   `FilterSelected` drops exactly the deselected IDs). This module does the
//!   same and preserves the conflict verbatim on reload instead of silently
//!   normalizing it.
//! - `select_routes` validates every requested NetID against the known set
//!   **before** mutating, because a non-append request wipes the current
//!   selection first. A request whose IDs are all unknown performs no mutation
//!   (and does not clear `deselect_all`); a mixed request applies the valid part
//!   and reports the unknown IDs.
//! - `deselect_routes` is a no-op under `deselect_all` (upstream returns nil
//!   before validating), otherwise it reports unknown IDs but applies the valid
//!   ones.
//! - `select_all` clears both lists and the flag; `deselect_all` clears both
//!   lists and sets the flag — i.e. it also covers networks that only appear
//!   later. An explicit selection clears the flag and re-enables default-on for
//!   everything that is not explicitly deselected.
//! - Exit nodes are dual-family: an IPv4 `0.0.0.0/0` row **or** a `::/0` row
//!   that forms a v4/v6 exit pair ([`is_paired_v6_exit`], upstream
//!   `route.V6ExitSuffix` + `SyncPairedSelection`). Without an explicit user
//!   selection a candidate is only eligible when `skip_auto_apply == false`;
//!   an explicit user pick overrides that flag. At most **one** exit NetID
//!   stays active. An explicit exit selection deselects every other known exit
//!   in the same request, and management reconciliation
//!   ([`RouteSelector::reconcile_exit_nodes`]) picks the lexicographically
//!   smallest preferred NetID for determinism. The flag is never auto-cleared
//!   by reconciliation.
//!
//! ## The v4/v6 exit pair is ONE toggle
//!
//! Management synthesizes a `::/0` row with `NetID = "<base>-v6"` for every
//! `0.0.0.0/0` exit (upstream `filterAndExpandRoutes`). The pair is selected
//! together: the base NetID is the only thing the user selects or the
//! arbitration counts, and [`RouteSelector::mirror_v6_exit_pairs`] (upstream
//! `SyncPairedSelection`) copies the base's explicit state onto the partner,
//! clearing any stale partner state when the base has none. A `::/0` row that
//! cannot form a pair — no base, a base that is not exactly `0.0.0.0/0`, or a
//! base NetID that itself ends in `-v6` (ambiguous) — is rejected BEFORE
//! selection ([`v6_pair_rejects`]): it never enters the known set, the
//! selection set or the logical-network list, and it can never activate a v6
//! default route. A normal (non-default) route whose NetID merely ends in
//! `-v6` is a legitimate original NetID and is left alone.
//!
//! After the single-exit arbitration the two families are verified to agree
//! (base selected ⇔ partner selected); a mismatch is repaired with the base as
//! the truth and reported as a [`V6PairFix`] (the connector renders it as
//! `N6_ROUTE_MAP|pair-fix|...`). `deselect_all` leaves the pair off like every
//! other network.
//! - `skip_auto_apply` is consulted **only** for exit nodes (upstream
//!   `applyExitNodeFilter`); it never disables a plain subnet route, and this
//!   module does not invent such a bypass.
//! - The connector owns the wiring: every applied NetworkMap and every live
//!   selection update goes through `connector.rs`'s ONE entry
//!   `effective_routes` = [`RouteSelector::reconcile_exit_nodes`] then
//!   [`RouteSelector::filter_selected_exit_nodes`] (upstream
//!   `updateRouteSelectorFromManagement` → `FilterSelectedExitNodes`), so the
//!   single active exit comes from the reconcile's state write.
//!
//! ## Out of scope (deliberately)
//!
//! No DNS, no persistence, no NAPI surface and no connector dependency (the
//! connector calls in; this module never calls out), no compatibility layer for
//! the upstream Go document shape (see below). The v6 pairs are only
//! synthesized by management once this peer advertises the IPv6-overlay
//! capability, so S2's pairing has no real input yet (design §7 C2): the
//! behavior is proven with map fixtures.
//!
//! ## Persisted JSON shape (local state, snake_case)
//!
//! [`RouteSelector::to_json`] emits exactly
//! `{"selected_routes":[...],"deselected_routes":[...],"deselect_all":bool}`
//! with both arrays sorted ascending, so the document is deterministic
//! regardless of mutation order. [`RouteSelector::from_json`] accepts that
//! shape: missing keys become empty/false, an empty or `null` document is a
//! fresh (all-default) selector, duplicate known keys and wrong value types are
//! loud errors, and unknown keys are ignored so a newer writer cannot wipe a
//! user's preference. Upstream serializes the two sets as JSON **objects**
//! (Go `map` marshalling); that legacy object form is intentionally not
//! accepted here — this client owns its own state document and writes arrays.
//! NetIDs that no longer exist in the current map are preserved on load (stale
//! preferences survive) but are rejected by the mutation APIs, which validate
//! against the live known set.

use std::collections::BTreeSet;
use std::fmt;

use crate::config;
use crate::config::{parse_document, Json};
use crate::network_map::ManagedRoute;
use crate::util::json_escape;

// ---------------------------------------------------------------------------
// model
// ---------------------------------------------------------------------------

/// Pure per-NetID route selection state.
///
/// Invariant: the mutation methods keep `selected_routes` and
/// `deselected_routes` disjoint; only [`RouteSelector::from_json`] can load a
/// contradictory document, which is preserved as loaded (see module docs for
/// the resolution rule).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteSelector {
    /// NetIDs the user explicitly selected (distinguishes an explicit pick from
    /// the default and keeps the exit-node pick across restarts).
    selected_routes: BTreeSet<String>,
    /// NetIDs the user explicitly deselected.
    deselected_routes: BTreeSet<String>,
    /// Global "everything off" flag; unlike a per-ID deselection it also covers
    /// networks that do not exist yet.
    deselect_all: bool,
}

/// Reason a selection request or a persisted-state load was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteSelectorError {
    /// Requested NetIDs that are not in the known set. The valid part of the
    /// same request was still applied (upstream parity) unless every requested
    /// ID was unknown, in which case the state is untouched.
    UnknownRoutes(Vec<String>),
    /// The persisted state document could not be read (JSON syntax or shape).
    State { offset: usize, msg: String },
}

impl RouteSelectorError {
    fn state(offset: usize, msg: impl Into<String>) -> Self {
        RouteSelectorError::State { offset, msg: msg.into() }
    }

    fn from_config(err: config::ConfigError) -> Self {
        match err {
            config::ConfigError::Json { offset, msg } => RouteSelectorError::State { offset, msg },
            config::ConfigError::Field { field, reason } => {
                RouteSelectorError::State { offset: 0, msg: format!("field '{field}': {reason}") }
            }
        }
    }
}

impl fmt::Display for RouteSelectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RouteSelectorError::UnknownRoutes(ids) => {
                write!(f, "route selector: unknown route net id(s): {}", ids.join(", "))
            }
            RouteSelectorError::State { offset, msg } => {
                write!(f, "route selector state: invalid JSON at byte {offset}: {msg}")
            }
        }
    }
}

impl std::error::Error for RouteSelectorError {}

/// Read-only grouped view of one logical network (one NetID) in a route list,
/// for UI listing and integration checks. Plain data; no framework.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogicalNetwork<'a> {
    /// Logical network identity (the selection unit).
    pub net_id: &'a str,
    /// Distinct advertised prefixes of this network, in first-seen map order
    /// (HA candidates of one network share the prefix).
    pub prefixes: Vec<config::Route>,
    /// Number of HA candidate rows carrying this NetID.
    pub candidate_count: usize,
    /// Current selection state ([`RouteSelector::is_selected`]).
    pub enabled: bool,
    /// True when the network is an exit node: a `0.0.0.0/0` base, or the
    /// valid `::/0` partner merged into it.
    pub is_exit: bool,
    /// True when management lets this network be applied automatically: at
    /// least one candidate row carries `skip_auto_apply == false` — the exact
    /// predicate [`RouteSelector::reconcile_exit_nodes`] uses (`any`, not just
    /// the first HA candidate). Only exits consume it upstream; for a non-exit
    /// network it is still the honest per-group aggregate of the flag.
    pub auto_apply: bool,
}

// ---------------------------------------------------------------------------
// pure helpers
// ---------------------------------------------------------------------------

/// Suffix management appends to a v4 exit NetID to synthesize its v6 partner
/// (upstream `route.V6ExitSuffix`).
pub const V6_EXIT_SUFFIX: &str = "-v6";

/// The base NetID of a synthesized `-v6` exit row (`"net-d-v6"` → `"net-d"`).
/// `None` when the NetID carries no suffix — a plain `::/0` row is therefore
/// never a pair on its own.
pub fn v6_exit_pair_base(net_id: &str) -> Option<String> {
    net_id.strip_suffix(V6_EXIT_SUFFIX).map(str::to_string)
}

/// Why a `::/0` row was rejected before it could enter selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V6PairRejectReason {
    /// No base row with the stripped NetID (includes a `::/0` row whose NetID
    /// has no `-v6` suffix at all).
    NoBase,
    /// A base row exists but carries no `0.0.0.0/0` route.
    BaseNotDefault,
    /// The stripped base NetID itself ends in `-v6`, so `X-v6-v6` cannot be
    /// told apart from a legitimate original NetID.
    Ambiguous,
}

impl V6PairRejectReason {
    /// Stable reason token used by the `N6_ROUTE_MAP|pair-reject` diagnostic.
    pub fn as_str(self) -> &'static str {
        match self {
            V6PairRejectReason::NoBase => "no-base",
            V6PairRejectReason::BaseNotDefault => "base-not-default",
            V6PairRejectReason::Ambiguous => "ambiguous",
        }
    }
}

/// One original `::/0` row rejected before selection, for the diagnostic line
/// (`N6_ROUTE_MAP|pair-reject|net=…|network=…|reason=…`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct V6PairReject<'a> {
    pub route: &'a ManagedRoute,
    pub reason: V6PairRejectReason,
}

/// Selection token of a repaired pair, used by the `pair-fix` diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionState {
    Selected,
    Deselected,
}

impl SelectionState {
    pub fn as_str(self) -> &'static str {
        match self {
            SelectionState::Selected => "selected",
            SelectionState::Deselected => "deselected",
        }
    }

    fn of(selected: bool) -> Self {
        if selected {
            SelectionState::Selected
        } else {
            SelectionState::Deselected
        }
    }
}

/// One post-arbitration pair repair: the partner's selection was forced to the
/// base's (the base is the single truth). Rendered by the connector as
/// `N6_ROUTE_MAP|pair-fix|net=<base>|from=…|to=…`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V6PairFix {
    /// Base NetID (the pair identity the user selects).
    pub base: String,
    /// Partner's effective selection before the repair.
    pub from: SelectionState,
    /// Base's effective selection (the value the partner now follows).
    pub to: SelectionState,
}

/// The reason `route` is a rejected `::/0` row, or `None` when it is not a v6
/// default row or when the pair is valid.
fn v6_pair_reject_reason(
    route: &ManagedRoute,
    routes: &[ManagedRoute],
) -> Option<V6PairRejectReason> {
    if !route.network.is_default_v6() {
        return None;
    }
    let Some(base) = v6_exit_pair_base(&route.net_id) else {
        return Some(V6PairRejectReason::NoBase);
    };
    if base.ends_with(V6_EXIT_SUFFIX) {
        return Some(V6PairRejectReason::Ambiguous);
    }
    let mut base_exists = false;
    let mut base_is_default = false;
    for candidate in routes {
        if candidate.net_id != base {
            continue;
        }
        base_exists = true;
        if candidate.network.is_default_v4() {
            base_is_default = true;
            break;
        }
    }
    if !base_exists {
        Some(V6PairRejectReason::NoBase)
    } else if !base_is_default {
        Some(V6PairRejectReason::BaseNotDefault)
    } else {
        None
    }
}

/// True when this `::/0` row is the synthesized partner of a `0.0.0.0/0` base
/// in the SAME map: the NetID ends in `-v6`, the base NetID (suffix removed)
/// names a `0.0.0.0/0` route, and this row is exactly `::/0`
/// (upstream `route.V6ExitMergeSet`).
pub fn is_paired_v6_exit(route: &ManagedRoute, routes: &[ManagedRoute]) -> bool {
    route.network.is_default_v6() && v6_pair_reject_reason(route, routes).is_none()
}

/// True when the row must be dropped before selection/WG/platform: a `::/0`
/// row whose pair does not hold (orphan or naming conflict). A non-default
/// route whose NetID merely ends in `-v6` is never rejected.
pub fn is_rejected_v6_exit(route: &ManagedRoute, routes: &[ManagedRoute]) -> bool {
    v6_pair_reject_reason(route, routes).is_some()
}

/// Every rejected `::/0` row in map order, with its reason (the diagnostic
/// feed for `N6_ROUTE_MAP|pair-reject`). Empty for a graph without v6 rows.
pub fn v6_pair_rejects(routes: &[ManagedRoute]) -> Vec<V6PairReject<'_>> {
    routes
        .iter()
        .filter_map(|route| {
            v6_pair_reject_reason(route, routes)
                .map(|reason| V6PairReject { route, reason })
        })
        .collect()
}

/// True when the route is an exit node: an IPv4 `0.0.0.0/0` row, or a `::/0`
/// row whose v4/v6 pair holds in this map.
pub fn is_exit_route(route: &ManagedRoute, routes: &[ManagedRoute]) -> bool {
    route.network.is_default_v4() || is_paired_v6_exit(route, routes)
}

/// Every distinct NetID in the map, sorted ascending (the "known set" the
/// mutation APIs validate against). Rejected `::/0` rows are not known.
pub fn known_net_ids(routes: &[ManagedRoute]) -> Vec<String> {
    routes
        .iter()
        .filter(|r| !is_rejected_v6_exit(r, routes))
        .map(|r| r.net_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Every distinct exit-node NetID in the map, sorted ascending. A valid pair
/// contributes both `base` and `base-v6`.
pub fn exit_net_ids(routes: &[ManagedRoute]) -> Vec<String> {
    routes
        .iter()
        .filter(|r| is_exit_route(r, routes))
        .map(|r| r.net_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn min_net_id(ids: &[String]) -> Option<String> {
    ids.iter().min().cloned()
}

/// Every valid exit pair as `(base, partner)` in deterministic (sorted) order.
fn paired_v6_exit_pairs(routes: &[ManagedRoute]) -> Vec<(String, String)> {
    let mut pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for route in routes {
        if !is_paired_v6_exit(route, routes) {
            continue;
        }
        if let Some(base) = v6_exit_pair_base(&route.net_id) {
            pairs.insert((base, route.net_id.clone()));
        }
    }
    pairs.into_iter().collect()
}

/// NetIDs of every valid `-v6` partner in the map, sorted. These rows are
/// merged into their base for the UI/public IPv4 projection, so the connector
/// hides their selection state from the public catalog document (the persisted
/// selector state keeps them — see [`RouteSelector::to_json`]).
pub fn v6_pair_partner_net_ids(routes: &[ManagedRoute]) -> Vec<String> {
    paired_v6_exit_pairs(routes).into_iter().map(|(_, partner)| partner).collect()
}

/// True when `net_id` names a valid `-v6` partner (not a base exit).
fn is_paired_v6_partner(net_id: &str, routes: &[ManagedRoute]) -> bool {
    routes.iter().any(|r| r.net_id == net_id && is_paired_v6_exit(r, routes))
}

/// The partner NetID of a base exit, when the pair holds.
fn paired_partner_for_base(base: &str, routes: &[ManagedRoute]) -> Option<String> {
    for route in routes {
        if route.net_id != format!("{base}{V6_EXIT_SUFFIX}") {
            continue;
        }
        if is_paired_v6_exit(route, routes) {
            return Some(route.net_id.clone());
        }
    }
    None
}

/// Normalize a selection request to whole pairs (upstream `ExpandV6ExitPairs`):
/// a `-v6` partner named directly is the base's toggle, and a named base exit
/// also names its partner so exclusivity keeps the pair together.
fn expand_exit_pairs(ids: &[String], routes: &[ManagedRoute]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        let base = if is_paired_v6_partner(id, routes) {
            v6_exit_pair_base(id).unwrap_or_else(|| id.clone())
        } else {
            id.clone()
        };
        if !out.contains(&base) {
            out.push(base);
        }
    }
    let bases = out.clone();
    for base in &bases {
        if let Some(partner) = paired_partner_for_base(base, routes) {
            if !out.contains(&partner) {
                out.push(partner);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// selector
// ---------------------------------------------------------------------------

impl RouteSelector {
    /// A fresh selector: nothing explicit, everything default-on.
    pub fn new() -> Self {
        RouteSelector::default()
    }

    /// The global deselect-all flag (callers enforcing per-NetID invariants must
    /// leave the selection alone while it is set).
    pub fn is_deselect_all(&self) -> bool {
        self.deselect_all
    }

    /// Explicitly selected NetIDs, sorted (immutable view for persistence/UI).
    pub fn selected_routes(&self) -> &BTreeSet<String> {
        &self.selected_routes
    }

    /// Explicitly deselected NetIDs, sorted (immutable view for persistence/UI).
    pub fn deselected_routes(&self) -> &BTreeSet<String> {
        &self.deselected_routes
    }

    /// Whether a NetID is currently selected. Default-on: a NetID nobody
    /// mentioned — including one that does not exist yet — is selected unless
    /// the global flag is set.
    pub fn is_selected(&self, net_id: &str) -> bool {
        if self.deselect_all {
            return false;
        }
        !self.deselected_routes.contains(net_id)
    }

    /// Whether the user (or a previous reconciliation) explicitly touched this
    /// NetID, in either direction. An explicit selection outranks management's
    /// `skip_auto_apply` flag.
    pub fn has_user_selection(&self, net_id: &str) -> bool {
        self.selected_routes.contains(net_id) || self.deselected_routes.contains(net_id)
    }

    /// Reset to all-selected: clears both lists and the global flag, so networks
    /// appearing later are selected too.
    pub fn select_all(&mut self) {
        self.deselect_all = false;
        self.selected_routes.clear();
        self.deselected_routes.clear();
    }

    /// Turn everything off, including networks that appear later: clears both
    /// lists and sets the global flag.
    pub fn deselect_all(&mut self) {
        self.deselect_all = true;
        self.selected_routes.clear();
        self.deselected_routes.clear();
    }

    /// Select the given NetIDs (upstream `RouteSelector.SelectRoutes`).
    ///
    /// `known` is the live NetID set ([`known_net_ids`]). Every requested ID is
    /// validated first: unknown IDs are collected and returned, and a request
    /// whose IDs are *all* unknown performs no mutation at all (a non-append
    /// request would otherwise wipe the selection and put nothing back). A mixed
    /// request still applies its valid part. `append == false` replaces the
    /// whole selection: every known NetID is marked deselected first, then the
    /// requested ones are selected. An empty `append == false` request is the
    /// upstream "deselect everything known" boundary, not an error. Selecting
    /// clears `deselect_all`.
    pub fn select_routes(
        &mut self,
        net_ids: &[String],
        append: bool,
        known: &[String],
    ) -> Result<(), RouteSelectorError> {
        let known_set: BTreeSet<&str> = known.iter().map(String::as_str).collect();
        let mut available: Vec<&str> = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        for id in net_ids {
            if known_set.contains(id.as_str()) {
                if !available.contains(&id.as_str()) {
                    available.push(id.as_str());
                }
            } else if !unknown.contains(id) {
                unknown.push(id.clone());
            }
        }

        if available.is_empty() && !unknown.is_empty() {
            return Err(RouteSelectorError::UnknownRoutes(unknown));
        }

        if !append || self.deselect_all {
            self.deselected_routes.clear();
            self.selected_routes.clear();
            for id in known {
                self.deselected_routes.insert(id.clone());
            }
        }
        for id in available {
            self.deselected_routes.remove(id);
            self.selected_routes.insert(id.to_string());
        }
        self.deselect_all = false;

        if unknown.is_empty() {
            Ok(())
        } else {
            Err(RouteSelectorError::UnknownRoutes(unknown))
        }
    }

    /// Deselect the given NetIDs (upstream `RouteSelector.DeselectRoutes`).
    ///
    /// Under `deselect_all` this is a no-op and reports nothing (upstream
    /// returns before validating). Otherwise unknown IDs are reported while the
    /// valid IDs are still deselected.
    pub fn deselect_routes(
        &mut self,
        net_ids: &[String],
        known: &[String],
    ) -> Result<(), RouteSelectorError> {
        if self.deselect_all {
            return Ok(());
        }
        let known_set: BTreeSet<&str> = known.iter().map(String::as_str).collect();
        let mut unknown: Vec<String> = Vec::new();
        for id in net_ids {
            if !known_set.contains(id.as_str()) {
                if !unknown.contains(id) {
                    unknown.push(id.clone());
                }
                continue;
            }
            self.deselected_routes.insert(id.clone());
            self.selected_routes.remove(id);
        }
        if unknown.is_empty() {
            Ok(())
        } else {
            Err(RouteSelectorError::UnknownRoutes(unknown))
        }
    }

    /// Copy every valid base exit's explicit selection onto its synthesized
    /// `-v6` partner (upstream `RouteSelector.SyncPairedSelection`), and CLEAR
    /// the partner's stale explicit state when the base carries none. A global
    /// `deselect_all` is a no-op (the flag already covers both rows).
    ///
    /// This runs before every read of the selection
    /// ([`RouteSelector::reconcile_exit_nodes`]) and after every write
    /// (select/deselect), so the pair is one toggle: the `-v6` row never
    /// carries an independent decision of its own.
    pub fn mirror_v6_exit_pairs(&mut self, routes: &[ManagedRoute]) {
        if self.deselect_all {
            return;
        }
        for (base, partner) in paired_v6_exit_pairs(routes) {
            let base_selected = self.selected_routes.contains(&base);
            let base_deselected = self.deselected_routes.contains(&base);
            self.selected_routes.remove(&partner);
            self.deselected_routes.remove(&partner);
            if base_selected {
                self.selected_routes.insert(partner);
            } else if base_deselected {
                self.deselected_routes.insert(partner);
            }
        }
    }

    /// Make `preferred` the only selected exit NetID among `exit_net_ids`
    /// (upstream `RouteSelector.SetExclusiveExitNode`): every other exit ID in
    /// the list is deselected, `preferred` (when non-empty) is selected, all in
    /// one step. Non-exit selections are never referenced. A global
    /// deselect-all is left untouched. `preferred == None` turns every listed
    /// exit off without touching anything else.
    ///
    /// Callers pass BASE exit NetIDs only: a `-v6` partner is not an
    /// independent unit, it follows its base through
    /// [`RouteSelector::mirror_v6_exit_pairs`].
    pub fn set_exclusive_exit_node(&mut self, preferred: Option<&str>, exit_net_ids: &[String]) {
        if self.deselect_all {
            return;
        }
        for id in exit_net_ids {
            if Some(id.as_str()) == preferred {
                continue;
            }
            self.deselected_routes.insert(id.clone());
            self.selected_routes.remove(id);
        }
        if let Some(preferred) = preferred {
            self.deselected_routes.remove(preferred);
            self.selected_routes.insert(preferred.to_string());
        }
    }

    /// Reconcile the single active exit node against the current map (upstream
    /// `DefaultManager.updateRouteSelectorFromManagement`): first mirror every
    /// v4/v6 pair, then let the user's persisted pick win (lexicographically
    /// smallest if legacy state holds several), otherwise the map's
    /// auto-applicable exit (`skip_auto_apply == false`, lexicographically
    /// smallest if several), otherwise activate no exit at all. Only BASE exit
    /// NetIDs are arbitrated; a `-v6` partner inherits through the mirror.
    ///
    /// Finally the two families are verified to agree (base selected ⇔ partner
    /// selected). A mismatch is repaired with the base as the truth and
    /// returned for the `N6_ROUTE_MAP|pair-fix` diagnostic. Does nothing while
    /// `deselect_all` is set — an explicit "all off" must not be undone by
    /// management auto-apply.
    pub fn reconcile_exit_nodes(&mut self, routes: &[ManagedRoute]) -> Vec<V6PairFix> {
        self.mirror_v6_exit_pairs(routes);
        if self.deselect_all {
            return Vec::new();
        }
        let exits = exit_net_ids(routes);
        if exits.is_empty() {
            return Vec::new();
        }
        let base_exits: Vec<String> = exits
            .iter()
            .filter(|id| !is_paired_v6_partner(id, routes))
            .cloned()
            .collect();
        if base_exits.is_empty() {
            return Vec::new();
        }
        let mut user_selected: Vec<String> = Vec::new();
        let mut management_selected: Vec<String> = Vec::new();
        for id in &base_exits {
            if self.has_user_selection(id) {
                if self.is_selected(id) {
                    user_selected.push(id.clone());
                }
            } else if routes.iter().any(|r| r.net_id == *id && !r.skip_auto_apply) {
                management_selected.push(id.clone());
            }
        }
        let preferred = min_net_id(&user_selected).or_else(|| min_net_id(&management_selected));
        self.set_exclusive_exit_node(preferred.as_deref(), &base_exits);
        self.repair_v6_pair_consistency(routes)
    }

    /// After arbitration, force every partner to the base's effective selection.
    /// Returns one [`V6PairFix`] per repaired pair (deterministic order).
    fn repair_v6_pair_consistency(&mut self, routes: &[ManagedRoute]) -> Vec<V6PairFix> {
        let mut fixes = Vec::new();
        for (base, partner) in paired_v6_exit_pairs(routes) {
            let base_selected = self.is_selected(&base);
            let partner_selected = self.is_selected(&partner);
            if base_selected == partner_selected {
                continue;
            }
            self.selected_routes.remove(&partner);
            self.deselected_routes.remove(&partner);
            if base_selected {
                self.selected_routes.insert(partner);
            } else {
                self.deselected_routes.insert(partner);
            }
            fixes.push(V6PairFix {
                base,
                from: SelectionState::of(partner_selected),
                to: SelectionState::of(base_selected),
            });
        }
        fixes
    }

    /// Select one logical network by NetID, validating against the live map and
    /// enforcing exit-node exclusivity (upstream `DefaultManager.SelectRoutes`
    /// with `appendRoute = true`: the UI checkbox behaviour — other networks
    /// keep their state). Unknown NetID: error, state untouched.
    pub fn select(&mut self, net_id: &str, routes: &[ManagedRoute]) -> Result<(), RouteSelectorError> {
        self.select_routes_exclusive(&[net_id.to_string()], true, routes)
    }

    /// Deselect one logical network by NetID, validating against the live map.
    /// Unknown NetID: error, state untouched. (Deselecting an exit simply turns
    /// it off; exclusivity only constrains activation.) A `-v6` partner is the
    /// base's toggle, so both members of the pair are deselected together.
    pub fn deselect(
        &mut self,
        net_id: &str,
        routes: &[ManagedRoute],
    ) -> Result<(), RouteSelectorError> {
        let known = known_net_ids(routes);
        let targets = expand_exit_pairs(&[net_id.to_string()], routes);
        let result = self.deselect_routes(&targets, &known);
        self.mirror_v6_exit_pairs(routes);
        result
    }

    /// Batch selection against the live map, with exit-node exclusivity
    /// (upstream `DefaultManager.selectRoutes`): after applying the selection,
    /// if the request activates an exit NetID, every other known exit NetID is
    /// deselected. Exclusivity runs even when the selection reports a partial
    /// (unknown-ID) failure, because the valid part of the request was applied.
    ///
    /// Requests are expanded to whole pairs (upstream `ExpandV6ExitPairs`): a
    /// named base exit also selects its `-v6` partner, so the unit of
    /// exclusivity is the pair. A `-v6` partner named directly is the base's
    /// toggle (a `::/0` row is never an independent option); an orphan `::/0`
    /// row is not in the known set and is reported as unknown without
    /// activating any v6 default route.
    pub fn select_routes_exclusive(
        &mut self,
        net_ids: &[String],
        append: bool,
        routes: &[ManagedRoute],
    ) -> Result<(), RouteSelectorError> {
        let known = known_net_ids(routes);
        let expanded = expand_exit_pairs(net_ids, routes);
        let request: BTreeSet<&str> = expanded.iter().map(String::as_str).collect();
        let result = self.select_routes(&expanded, append, &known);

        let exits = exit_net_ids(routes);
        let activates = exits.iter().any(|id| request.contains(id.as_str()));
        if activates {
            let others: Vec<String> =
                exits.iter().filter(|id| !request.contains(id.as_str())).cloned().collect();
            if !others.is_empty() {
                // Every `others` entry is in `known`, so this can only report
                // nothing; it also cannot silently fail to deselect a sibling.
                let _ = self.deselect_routes(&others, &known);
            }
        }
        self.mirror_v6_exit_pairs(routes);
        result
    }

    /// Select-all followed by the immediate exit-node reconciliation (upstream
    /// `DefaultManager.selectAllRoutes`), so wiping the explicit state cannot
    /// leave two auto-applicable exit nodes active at once.
    pub fn select_all_reconciled(&mut self, routes: &[ManagedRoute]) {
        self.select_all();
        self.reconcile_exit_nodes(routes);
    }

    /// Routes to apply, cloned, in map order: everything selected by default,
    /// minus explicitly deselected NetIDs (all HA candidates of a NetID share
    /// the verdict). `skip_auto_apply` is not consulted here — see
    /// [`RouteSelector::filter_selected_exit_nodes`].
    pub fn filter_selected(&self, routes: &[ManagedRoute]) -> Vec<ManagedRoute> {
        self.filter_selected_refs(routes).into_iter().cloned().collect()
    }

    /// Borrowing variant of [`RouteSelector::filter_selected`] (no clone).
    ///
    /// A rejected orphan `::/0` row is never part of the selected set, so it
    /// is dropped here even though its NetID was never explicitly deselected.
    pub fn filter_selected_refs<'a>(&self, routes: &'a [ManagedRoute]) -> Vec<&'a ManagedRoute> {
        if self.deselect_all {
            return Vec::new();
        }
        routes
            .iter()
            .filter(|r| {
                !is_rejected_v6_exit(r, routes) && !self.deselected_routes.contains(&r.net_id)
            })
            .collect()
    }

    /// Routes to apply with the exit-node rule applied (upstream
    /// `FilterSelectedExitNodes`), cloned, in map order. Non-exit networks are
    /// included unless their NetID is deselected. An exit network without an
    /// explicit user selection contributes only its auto-applicable candidates
    /// (`skip_auto_apply == false`); when it has an explicit selection the whole
    /// candidate group is kept. A deselected NetID is always excluded, as is
    /// everything under `deselect_all`.
    pub fn filter_selected_exit_nodes(&self, routes: &[ManagedRoute]) -> Vec<ManagedRoute> {
        self.filter_selected_exit_nodes_refs(routes).into_iter().cloned().collect()
    }

    /// Borrowing variant of [`RouteSelector::filter_selected_exit_nodes`].
    pub fn filter_selected_exit_nodes_refs<'a>(
        &self,
        routes: &'a [ManagedRoute],
    ) -> Vec<&'a ManagedRoute> {
        if self.deselect_all {
            return Vec::new();
        }
        let exit_nets: BTreeSet<&str> = routes
            .iter()
            .filter(|r| is_exit_route(r, routes))
            .map(|r| r.net_id.as_str())
            .collect();
        routes
            .iter()
            .filter(|r| {
                if is_rejected_v6_exit(r, routes) {
                    return false;
                }
                let net_id = r.net_id.as_str();
                if self.deselected_routes.contains(net_id) {
                    return false;
                }
                if !exit_nets.contains(net_id) {
                    return true;
                }
                // An explicit user selection overrides management's flag;
                // otherwise only auto-applicable candidates stay on.
                self.has_user_selection(net_id) || !r.skip_auto_apply
            })
            .collect()
    }

    /// Group the map into one [`LogicalNetwork`] per NetID, in first-seen order.
    ///
    /// A valid v4/v6 exit pair is ONE logical network: it is listed under the
    /// base NetID and its `prefixes` carry both families; the synthesized
    /// `-v6` row is not a second network. Rejected orphan `::/0` rows are
    /// excluded entirely. First-seen order and the `Eq`-dedup of prefixes are
    /// unchanged.
    pub fn logical_networks<'a>(&self, routes: &'a [ManagedRoute]) -> Vec<LogicalNetwork<'a>> {
        let mut out: Vec<LogicalNetwork<'a>> = Vec::new();
        for route in routes {
            if is_rejected_v6_exit(route, routes) {
                continue;
            }
            if is_paired_v6_exit(route, routes) {
                // Merged into its base's entry (below); never its own network.
                continue;
            }
            if let Some(net) = out.iter_mut().find(|n| n.net_id == route.net_id.as_str()) {
                net.candidate_count += 1;
                if !net.prefixes.contains(&route.network) {
                    net.prefixes.push(route.network);
                }
                net.is_exit |= is_exit_route(route, routes);
                net.auto_apply |= !route.skip_auto_apply;
            } else {
                let mut prefixes = vec![route.network];
                if let Some(partner) = paired_partner_for_base(&route.net_id, routes) {
                    if let Some(partner_row) = routes.iter().find(|r| r.net_id == partner) {
                        if !prefixes.contains(&partner_row.network) {
                            prefixes.push(partner_row.network);
                        }
                    }
                }
                out.push(LogicalNetwork {
                    net_id: route.net_id.as_str(),
                    prefixes,
                    candidate_count: 1,
                    enabled: self.is_selected(&route.net_id),
                    is_exit: is_exit_route(route, routes),
                    auto_apply: !route.skip_auto_apply,
                });
            }
        }
        out
    }

    /// Serialize to the local-state document (see module docs): fixed key order,
    /// arrays sorted ascending, snake_case.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"selected_routes\":{},\"deselected_routes\":{},\"deselect_all\":{}}}",
            net_id_array(&self.selected_routes),
            net_id_array(&self.deselected_routes),
            self.deselect_all,
        )
    }

    /// Serialize exactly like [`RouteSelector::to_json`] while OMITTING the
    /// given NetIDs. The connector uses this for the public
    /// `connector_routes_json()` document: the synthesized `-v6` partner
    /// states stay internal (the persisted document keeps them), so the public
    /// IPv4 projection is byte-identical to the same map without pairs.
    /// `hidden.is_empty()` is byte-identical to [`RouteSelector::to_json`].
    pub fn to_json_hiding(&self, hidden: &[String]) -> String {
        if hidden.is_empty() {
            return self.to_json();
        }
        let hidden: BTreeSet<&str> = hidden.iter().map(String::as_str).collect();
        let selected: BTreeSet<String> =
            self.selected_routes.iter().filter(|id| !hidden.contains(id.as_str())).cloned().collect();
        let deselected: BTreeSet<String> = self
            .deselected_routes
            .iter()
            .filter(|id| !hidden.contains(id.as_str()))
            .cloned()
            .collect();
        format!(
            "{{\"selected_routes\":{},\"deselected_routes\":{},\"deselect_all\":{}}}",
            net_id_array(&selected),
            net_id_array(&deselected),
            self.deselect_all,
        )
    }

    /// Parse a persisted local-state document. An empty or `null` document is a
    /// fresh selector (upstream `UnmarshalJSON`); missing keys become
    /// empty/false; duplicate known keys and wrong value types are errors;
    /// unknown keys are ignored. NetIDs are not validated here — stale
    /// preferences are preserved and only rejected by the mutation APIs.
    pub fn from_json(text: &str) -> Result<Self, RouteSelectorError> {
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed == "null" {
            return Ok(RouteSelector::new());
        }
        let doc = parse_document(text).map_err(RouteSelectorError::from_config)?;
        Self::from_value(&doc)
    }

    /// Parse an ALREADY PARSED selector document — the adapter the start
    /// configuration uses for its `route_selection` object
    /// ([`crate::connector::ConnectorConfig`]). The start reader has already
    /// run the one strict JSON parser over the whole document, so this entry
    /// point runs the SAME shape/value rules as [`RouteSelector::from_json`]
    /// on that parsed value instead of rendering it back to text and parsing
    /// it a second time. `Json::Null` (like the empty/`null` text form) is a
    /// fresh all-default selector; any other non-object is a loud error.
    ///
    /// `pub(crate)`: the parsed-JSON value type is crate-private, so this
    /// adapter is too (the public entry point remains `from_json`).
    pub(crate) fn from_value(value: &Json) -> Result<Self, RouteSelectorError> {
        let entries = match value {
            Json::Null => return Ok(RouteSelector::new()),
            Json::Obj(entries) => entries,
            _ => return Err(RouteSelectorError::state(0, "expected a JSON object")),
        };

        let mut selected: Option<BTreeSet<String>> = None;
        let mut deselected: Option<BTreeSet<String>> = None;
        let mut deselect_all: Option<bool> = None;
        for (key, value) in entries {
            match key.as_str() {
                "selected_routes" => {
                    if selected.is_some() {
                        return Err(RouteSelectorError::state(0, "duplicate field 'selected_routes'"));
                    }
                    selected = Some(net_id_set(value, "selected_routes")?);
                }
                "deselected_routes" => {
                    if deselected.is_some() {
                        return Err(RouteSelectorError::state(
                            0,
                            "duplicate field 'deselected_routes'",
                        ));
                    }
                    deselected = Some(net_id_set(value, "deselected_routes")?);
                }
                "deselect_all" => {
                    if deselect_all.is_some() {
                        return Err(RouteSelectorError::state(0, "duplicate field 'deselect_all'"));
                    }
                    match value {
                        Json::Bool(flag) => deselect_all = Some(*flag),
                        _ => {
                            return Err(RouteSelectorError::state(
                                0,
                                "field 'deselect_all' must be a boolean",
                            ))
                        }
                    }
                }
                // Unknown keys are ignored: a newer writer must not wipe the
                // user's preference (upstream json.Unmarshal behaves the same).
                _ => {}
            }
        }

        Ok(RouteSelector {
            selected_routes: selected.unwrap_or_default(),
            deselected_routes: deselected.unwrap_or_default(),
            deselect_all: deselect_all.unwrap_or(false),
        })
    }
}

fn net_id_set(value: &Json, field: &str) -> Result<BTreeSet<String>, RouteSelectorError> {
    match value {
        Json::Arr(items) => {
            let mut set = BTreeSet::new();
            for item in items {
                match item {
                    Json::Str(id) => {
                        set.insert(id.clone());
                    }
                    _ => {
                        return Err(RouteSelectorError::state(
                            0,
                            format!("field '{field}' must be an array of strings"),
                        ))
                    }
                }
            }
            Ok(set)
        }
        _ => Err(RouteSelectorError::state(0, format!("field '{field}' must be an array of strings"))),
    }
}

fn net_id_array(ids: &BTreeSet<String>) -> String {
    let mut out = String::from("[");
    for (index, id) in ids.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&json_escape(id));
        out.push('"');
    }
    out.push(']');
    out
}

// ---------------------------------------------------------------------------
// unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Route;

    fn route(
        net_id: &str,
        id: &str,
        peer: &str,
        metric: i64,
        network: [u8; 4],
        prefix_len: u8,
    ) -> ManagedRoute {
        ManagedRoute {
            id: id.into(),
            network: Route::new_v4(network, prefix_len).expect("valid v4 test prefix"),
            domains: vec![],
            net_id: net_id.into(),
            network_type: 1,
            peer: peer.into(),
            metric,
            masquerade: true,
            keep_route: true,
            skip_auto_apply: false,
        }
    }

    fn subnet(net_id: &str, id: &str) -> ManagedRoute {
        route(net_id, id, "router-key", 10, [192, 168, 50, 0], 24)
    }

    fn exit(net_id: &str, id: &str, skip_auto_apply: bool) -> ManagedRoute {
        let mut route = route(net_id, id, "exit-router-key", 10, [0, 0, 0, 0], 0);
        route.skip_auto_apply = skip_auto_apply;
        route
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn v6_default(net_id: &str, id: &str) -> ManagedRoute {
        ManagedRoute {
            id: id.into(),
            network: Route::new_v6([0u8; 16], 0).expect("::/0"),
            domains: vec![],
            net_id: net_id.into(),
            network_type: 2,
            peer: "exit-router-key".into(),
            metric: 10,
            masquerade: true,
            keep_route: true,
            skip_auto_apply: false,
        }
    }

    /// A synthesized `-v6` `::/0` row (the v6 partner of a v4 exit).
    fn v6_exit(net_id: &str, id: &str, skip_auto_apply: bool) -> ManagedRoute {
        let mut route = v6_default(net_id, id);
        route.skip_auto_apply = skip_auto_apply;
        route
    }

    /// One valid v4/v6 exit pair: `base` (`0.0.0.0/0`) + `base-v6` (`::/0`).
    fn exit_pair(base: &str, skip_auto_apply: bool) -> Vec<ManagedRoute> {
        vec![
            exit(base, &format!("r-{base}-v4"), skip_auto_apply),
            v6_exit(&format!("{base}-v6"), &format!("r-{base}-v6"), skip_auto_apply),
        ]
    }

    /// S2: the synthesized `::/0` row is an exit ONLY as the partner of a
    /// `0.0.0.0/0` base in the same map; an orphan `::/0` is rejected before
    /// selection and can never activate a v6 default route.
    #[test]
    fn paired_v6_default_is_an_exit_while_orphans_are_not() {
        let v4_exit = exit("net-d", "r-v4-exit", false);
        let v6_row = v6_default("net-d-v6", "r-v6-default");
        let orphan = v6_default("orphan-v6", "r-orphan");
        let routes = vec![v4_exit.clone(), v6_row.clone(), orphan.clone()];

        assert!(is_exit_route(&v4_exit, &routes));
        assert!(is_paired_v6_exit(&v6_row, &routes));
        assert!(is_exit_route(&v6_row, &routes));
        assert!(!is_exit_route(&orphan, &routes), "an unpaired ::/0 is not an exit");
        assert_eq!(exit_net_ids(&routes), ids(&["net-d", "net-d-v6"]));
        assert_eq!(
            known_net_ids(&routes),
            ids(&["net-d", "net-d-v6"]),
            "the orphan NetID is rejected before the known set"
        );
        assert!(exit_net_ids(&[orphan.clone()]).is_empty());

        // Reconcile activates the pair (base explicitly, partner by mirror /
        // default-on); the orphan never appears in the effective set.
        let mut selector = RouteSelector::new();
        assert!(selector.reconcile_exit_nodes(&routes).is_empty());
        assert_eq!(selector.selected_routes().iter().cloned().collect::<Vec<_>>(), ids(&["net-d"]));
        assert!(selector.is_selected("net-d-v6"));
        let filtered = selector.filter_selected_exit_nodes(&routes);
        assert!(filtered.iter().any(|r| r.id == "r-v4-exit"));
        assert!(filtered.iter().any(|r| r.id == "r-v6-default"));
        assert!(!filtered.iter().any(|r| r.id == "r-orphan"));
        assert!(
            selector.filter_selected(&routes).iter().all(|r| r.id != "r-orphan"),
            "the generic filter drops the orphan too"
        );
    }

    /// The pair is ONE toggle: selecting/deselecting the base copies its
    /// explicit state onto the `-v6` partner; a partner named directly is the
    /// base's alias, never an independent option.
    #[test]
    fn selecting_or_deselecting_the_base_mirrors_the_v6_partner() {
        let routes = exit_pair("net-d", false);

        let mut selector = RouteSelector::new();
        selector.select("net-d", &routes).expect("known base");
        assert!(selector.is_selected("net-d"));
        assert!(selector.is_selected("net-d-v6"));
        assert!(selector.selected_routes().contains("net-d-v6"), "mirrored into persistence");

        // A directly named partner is normalized to the pair.
        let mut alias = RouteSelector::new();
        alias.select("net-d-v6", &routes).expect("the partner is the base's alias");
        assert!(alias.is_selected("net-d"));
        assert!(alias.is_selected("net-d-v6"));

        selector.deselect("net-d", &routes).expect("known base");
        assert!(!selector.is_selected("net-d"));
        assert!(!selector.is_selected("net-d-v6"), "the partner follows the base off");
        assert!(selector.deselected_routes().contains("net-d"));
        assert!(selector.deselected_routes().contains("net-d-v6"));
        assert!(selector.filter_selected_exit_nodes(&routes).is_empty());

        // Deselecting the partner alone also turns the whole pair off.
        let mut other = RouteSelector::new();
        other.deselect("net-d-v6", &routes).expect("alias");
        assert!(!other.is_selected("net-d"));
        assert!(!other.is_selected("net-d-v6"));
    }

    #[test]
    fn deselect_all_turns_the_whole_pair_off() {
        let routes = exit_pair("net-d", false);
        let mut selector = RouteSelector::new();
        selector.select("net-d", &routes).expect("known");

        selector.deselect_all();
        assert!(selector.is_deselect_all());
        assert!(!selector.is_selected("net-d"));
        assert!(!selector.is_selected("net-d-v6"));
        assert!(selector.selected_routes().is_empty());
        assert!(selector.deselected_routes().is_empty());
        assert!(selector.filter_selected_exit_nodes(&routes).is_empty());
    }

    /// `select_routes_exclusive` expands a base into its pair and treats the
    /// pair as the exclusivity unit: the other exit and ITS partner go off.
    #[test]
    fn exclusive_selection_treats_the_pair_as_one_unit() {
        let mut routes = exit_pair("exit-a", false);
        routes.extend(exit_pair("exit-b", false));
        routes.push(subnet("lan", "r-lan"));

        let mut selector = RouteSelector::new();
        selector.select("exit-b", &routes).expect("known");
        assert!(selector.is_selected("exit-b"));
        assert!(selector.is_selected("exit-b-v6"), "the requested pair stays together");
        assert!(!selector.is_selected("exit-a"), "the other base exit is off");
        assert!(!selector.is_selected("exit-a-v6"), "its partner follows it off");
        assert!(selector.is_selected("lan"), "non-exit selections are untouched");

        // The pair is one unit for replacement requests too.
        let request = ids(&["exit-a"]);
        selector
            .select_routes_exclusive(&request, false, &routes)
            .expect("known");
        assert!(selector.is_selected("exit-a") && selector.is_selected("exit-a-v6"));
        assert!(!selector.is_selected("exit-b") && !selector.is_selected("exit-b-v6"));
    }

    /// Orphan / naming-conflict `::/0` rows are rejected before selection with
    /// a reason, while a legitimate non-default route whose NetID merely ends in
    /// `-v6` is untouched.
    #[test]
    fn orphan_and_naming_conflict_v6_defaults_are_rejected_with_reasons() {
        let no_base = v6_default("ghost-v6", "r-ghost");
        let base_subnet = subnet("lan", "r-lan");
        let base_not_default = v6_default("lan-v6", "r-lan-v6");
        let base_a = exit("a", "r-a", false);
        let a_v6 = v6_default("a-v6", "r-a-v6");
        let ambiguous = v6_default("a-v6-v6", "r-a-v6-v6");
        let mut plain = subnet("office-v6", "r-office");
        plain.network = Route::new_v4([10, 0, 0, 0], 8).expect("valid v4 test prefix");

        let routes = vec![
            no_base,
            base_subnet,
            base_not_default,
            base_a,
            a_v6,
            ambiguous,
            plain.clone(),
        ];

        let rejects = v6_pair_rejects(&routes);
        let reasons: Vec<(&str, &str)> = rejects
            .iter()
            .map(|reject| (reject.route.net_id.as_str(), reject.reason.as_str()))
            .collect();
        assert_eq!(
            reasons,
            vec![
                ("ghost-v6", "no-base"),
                ("lan-v6", "base-not-default"),
                ("a-v6-v6", "ambiguous"),
            ]
        );

        // Rejected rows are not known, not exits and not logical networks.
        assert_eq!(
            known_net_ids(&routes),
            ids(&["a", "a-v6", "lan", "office-v6"]),
            "the orphan/ambiguous NetIDs never enter the known set"
        );
        assert_eq!(exit_net_ids(&routes), ids(&["a", "a-v6"]));
        assert!(!is_rejected_v6_exit(&plain, &routes), "a -v6 suffix is not a default route");
        assert!(!is_exit_route(&plain, &routes));
        assert_eq!(known_net_ids(&[plain.clone()]), ids(&["office-v6"]));

        let networks = RouteSelector::new().logical_networks(&routes);
        assert_eq!(
            networks.iter().map(|n| n.net_id).collect::<Vec<_>>(),
            vec!["lan", "a", "office-v6"]
        );
        // The valid pair is ONE logical network carrying both families.
        let pair = &networks[1];
        assert_eq!(pair.candidate_count, 1);
        assert_eq!(
            pair.prefixes,
            vec![
                Route::new_v4([0, 0, 0, 0], 0).expect("valid v4 test prefix"),
                Route::new_v6([0; 16], 0).expect("::/0"),
            ]
        );
        assert!(pair.is_exit);

        let mut selector = RouteSelector::new();
        assert!(selector.reconcile_exit_nodes(&routes).is_empty());
        let active: Vec<String> = selector
            .filter_selected_exit_nodes(&routes)
            .iter()
            .map(|r| r.net_id.clone())
            .collect();
        assert_eq!(active, ids(&["lan", "a", "a-v6", "office-v6"]));
    }

    /// A persisted `-v6` state that no longer has a base is tolerated: loading
    /// and reconciling never error and it can never activate a v6 default row.
    #[test]
    fn stale_partner_state_without_a_base_is_tolerated_and_inactive() {
        let routes = vec![subnet("lan", "r-lan")];
        let mut selector = RouteSelector::from_json(
            "{\"selected_routes\":[\"gone-v6\"],\"deselected_routes\":[],\"deselect_all\":false}",
        )
        .expect("stale state loads");

        assert!(selector.reconcile_exit_nodes(&routes).is_empty());
        assert!(selector.is_selected("gone-v6"), "the stale preference is preserved");
        assert_eq!(selector.filter_selected(&routes).len(), 1);
        assert!(selector.filter_selected_exit_nodes(&routes).iter().all(|r| r.net_id == "lan"));
        assert!(selector.to_json().contains("\"gone-v6\""));

        // With a base present but NO explicit base state, the mirror CLEARS a
        // stale partner state (upstream SyncPairedSelection) instead of letting
        // it decide the pair.
        let pair = exit_pair("net-d", false);
        for stale in [
            "{\"selected_routes\":[\"net-d-v6\"],\"deselected_routes\":[],\"deselect_all\":false}",
            "{\"selected_routes\":[],\"deselected_routes\":[\"net-d-v6\"],\"deselect_all\":false}",
        ] {
            let mut selector = RouteSelector::from_json(stale).expect("loads");
            assert!(selector.reconcile_exit_nodes(&pair).is_empty());
            assert!(selector.is_selected("net-d"));
            assert!(selector.is_selected("net-d-v6"), "the stale partner state was cleared");
            assert!(selector.selected_routes().contains("net-d"));
            assert!(!selector.selected_routes().contains("net-d-v6"));
            assert!(!selector.deselected_routes().contains("net-d-v6"));
        }
    }

    /// After the single-exit arbitration the two families must agree: the
    /// non-preferred pair's partner is forced to the base's verdict and the
    /// repair is reported for the `pair-fix` diagnostic.
    #[test]
    fn arbitration_repairs_an_inconsistent_pair_with_the_base_as_truth() {
        let mut routes = exit_pair("exit-a", false);
        routes.extend(exit_pair("exit-b", false));

        let mut selector = RouteSelector::new();
        let fixes = selector.reconcile_exit_nodes(&routes);
        assert_eq!(
            fixes,
            vec![V6PairFix {
                base: "exit-b".into(),
                from: SelectionState::Selected,
                to: SelectionState::Deselected,
            }],
            "the losing pair's ::/0 row follows its base off"
        );
        assert!(selector.is_selected("exit-a") && selector.is_selected("exit-a-v6"));
        assert!(!selector.is_selected("exit-b") && !selector.is_selected("exit-b-v6"));
        assert!(selector.deselected_routes().contains("exit-b-v6"));

        // A second reconcile is stable (no further repair).
        assert!(selector.reconcile_exit_nodes(&routes).is_empty());
        assert!(!selector.is_selected("exit-b-v6"));
    }

    /// Off-state neutrality: a map with no pairs selects, serializes and groups
    /// exactly as before S2 (the pair code has no input).
    #[test]
    fn legacy_graph_without_pairs_stays_byte_identical() {
        let routes = vec![
            subnet("lan", "r-lan"),
            exit("exit-a", "r-a", false),
            subnet("corp", "r-corp"),
        ];
        let mut selector = RouteSelector::new();
        assert!(selector.reconcile_exit_nodes(&routes).is_empty());
        let json = "{\"selected_routes\":[\"exit-a\"],\"deselected_routes\":[],\"deselect_all\":false}";
        assert_eq!(selector.to_json(), json);
        assert_eq!(RouteSelector::from_json(json).expect("loads").to_json(), json);
        assert_eq!(known_net_ids(&routes), ids(&["corp", "exit-a", "lan"]));
        assert_eq!(exit_net_ids(&routes), ids(&["exit-a"]));

        let networks = selector.logical_networks(&routes);
        assert_eq!(
            networks.iter().map(|n| (n.net_id, n.prefixes.len(), n.candidate_count)).collect::<Vec<_>>(),
            vec![("lan", 1, 1), ("exit-a", 1, 1), ("corp", 1, 1)],
            "first-seen order and one-prefix groups are unchanged"
        );
        assert_eq!(selector.filter_selected_exit_nodes(&routes).len(), 3);
        assert_eq!(selector.filter_selected(&routes).len(), 3);
    }

    #[test]
    fn default_state_selects_all_routes_and_networks_added_later() {
        let selector = RouteSelector::new();
        let routes = vec![subnet("lan", "r-lan"), subnet("corp", "r-corp")];
        assert!(!selector.is_deselect_all());
        assert_eq!(selector.filter_selected(&routes).len(), 2);
        assert_eq!(selector.filter_selected_exit_nodes(&routes).len(), 2);

        // A network nobody mentioned — including one that does not exist yet —
        // is selected by default.
        assert!(selector.is_selected("appears-later"));
        let with_future = vec![subnet("lan", "r-lan"), subnet("corp", "r-corp"), subnet("future", "r-future")];
        assert_eq!(selector.filter_selected(&with_future).len(), 3);
        assert!(selector.selected_routes().is_empty());
        assert!(selector.deselected_routes().is_empty());
    }

    /// The two `net_id=HostInternal` rows recorded in docs/route-audit.md
    /// (same prefix, distinct route IDs/peers, metric 100 vs 200) are one HA
    /// group and must toggle together.
    #[test]
    fn ha_group_candidates_toggle_together_and_reenable() {
        let routes = vec![
            route("HostInternal", "d29f0ml27eas73a9rqig", "F0GVt4oE", 200, [192, 168, 50, 0], 24),
            route("HostInternal", "d29f0ml27eas73a9rqig:r2", "t7tldQA3", 100, [192, 168, 50, 0], 24),
        ];
        let mut selector = RouteSelector::new();
        assert_eq!(known_net_ids(&routes), ids(&["HostInternal"]));

        selector.deselect("HostInternal", &routes).expect("known NetID");
        assert!(!selector.is_selected("HostInternal"));
        assert!(selector.filter_selected(&routes).is_empty());
        assert!(selector.filter_selected_exit_nodes(&routes).is_empty());

        selector.select("HostInternal", &routes).expect("known NetID");
        let back = selector.filter_selected(&routes);
        assert_eq!(back.len(), 2, "both HA candidates come back together");
        assert_eq!(
            back.iter().map(|r| r.metric).collect::<Vec<_>>(),
            vec![200, 100],
            "map order is preserved"
        );
    }

    #[test]
    fn independent_net_ids_toggle_without_cross_effect() {
        let routes = vec![subnet("lan", "r-lan"), subnet("corp", "r-corp")];
        let mut selector = RouteSelector::new();

        selector.deselect("lan", &routes).expect("known");
        let remaining = selector.filter_selected(&routes);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].net_id, "corp");

        selector.select("lan", &routes).expect("known");
        assert_eq!(selector.filter_selected(&routes).len(), 2);
    }

    #[test]
    fn unknown_id_mutation_is_atomic() {
        let routes = vec![subnet("a", "r-a"), subnet("b", "r-b")];
        let mut selector = RouteSelector::new();
        selector.deselect("b", &routes).expect("known");
        let before = selector.clone();

        let err = selector.select("missing", &routes).unwrap_err();
        assert_eq!(err, RouteSelectorError::UnknownRoutes(ids(&["missing"])));
        assert_eq!(selector, before, "a rejected select leaves the state untouched");

        let err = selector.deselect("missing", &routes).unwrap_err();
        assert_eq!(err, RouteSelectorError::UnknownRoutes(ids(&["missing"])));
        assert_eq!(selector, before, "a rejected deselect leaves the state untouched");
    }

    #[test]
    fn all_unknown_request_keeps_selection_and_deselect_all_policy() {
        let known = ids(&["a", "b"]);
        let mut selector = RouteSelector::new();
        selector.select_routes(&ids(&["a"]), false, &known).expect("known");
        assert!(!selector.is_selected("b"));

        let err = selector.select_routes(&ids(&["Missing"]), false, &known).unwrap_err();
        assert!(matches!(err, RouteSelectorError::UnknownRoutes(_)), "{err:?}");
        assert!(selector.is_selected("a"), "the previous selection survives a fully invalid request");
        assert!(!selector.is_selected("b"), "nothing else may become selected");

        // The early return must not clear the global "all off" policy, or a
        // typo'd NetID would silently re-enable every route.
        let mut off = RouteSelector::new();
        off.deselect_all();
        let err = off.select_routes(&ids(&["Missing"]), false, &known).unwrap_err();
        assert!(matches!(err, RouteSelectorError::UnknownRoutes(_)));
        assert!(off.is_deselect_all());
        assert!(!off.is_selected("not-in-the-map-yet"));
    }

    #[test]
    fn partial_unknown_request_applies_valid_ids_and_reports_error() {
        let known = ids(&["a", "b"]);

        // Unknown first, valid last (and the reverse) — both must select `a`,
        // deselect `b`, and report the unknown ID.
        for request in [ids(&["missing", "a"]), ids(&["a", "missing"])] {
            let mut selector = RouteSelector::new();
            let err = selector.select_routes(&request, false, &known).unwrap_err();
            assert_eq!(err, RouteSelectorError::UnknownRoutes(ids(&["missing"])));
            assert!(selector.is_selected("a"), "the valid part of the request is applied");
            assert!(!selector.is_selected("b"), "a replace request wipes the rest");
        }
    }

    #[test]
    fn empty_non_append_request_deselects_every_known_net_id() {
        let known = ids(&["a", "b"]);
        let mut selector = RouteSelector::new();
        selector.select_routes(&ids(&["a"]), false, &known).expect("known");

        selector.select_routes(&[], false, &known).expect("empty replace is not an error");
        assert!(!selector.is_selected("a"));
        assert!(!selector.is_selected("b"));
        assert!(!selector.is_deselect_all(), "an empty replace is not the global flag");
        assert!(selector.is_selected("c-appears-later"), "later networks are default-on again");
    }

    #[test]
    fn json_roundtrip_is_exact_and_order_independent() {
        let known = ids(&["corp", "lan"]);
        let mut selector = RouteSelector::new();
        selector.select_routes(&ids(&["lan"]), false, &known).expect("known");
        selector.deselect_routes(&ids(&["corp"]), &known).expect("known");

        let json = selector.to_json();
        assert_eq!(
            json,
            "{\"selected_routes\":[\"lan\"],\"deselected_routes\":[\"corp\"],\"deselect_all\":false}"
        );
        let reloaded = RouteSelector::from_json(&json).expect("own document");
        assert_eq!(reloaded, selector);
        assert_eq!(reloaded.to_json(), json, "reload is byte-stable");

        // Mutation order must not leak into the persisted document.
        let mut first = RouteSelector::new();
        first.deselect_routes(&ids(&["b", "a"]), &ids(&["a", "b", "c"])).expect("known");
        let mut second = RouteSelector::new();
        second.deselect_routes(&ids(&["a", "b"]), &ids(&["b", "c", "a"])).expect("known");
        assert_eq!(first.to_json(), second.to_json());
        assert_eq!(
            first.to_json(),
            "{\"selected_routes\":[],\"deselected_routes\":[\"a\",\"b\"],\"deselect_all\":false}"
        );

        let mut off = RouteSelector::new();
        off.deselect_all();
        assert_eq!(
            off.to_json(),
            "{\"selected_routes\":[],\"deselected_routes\":[],\"deselect_all\":true}"
        );
    }

    #[test]
    fn json_load_preserves_stale_net_ids_but_mutation_rejects_them() {
        let mut selector = RouteSelector::from_json(
            "{\"selected_routes\":[\"stale-net\",\"a\"],\"deselected_routes\":[\"gone\"],\"deselect_all\":false}",
        )
        .expect("loads");
        assert!(selector.is_selected("stale-net"), "a stale preference is preserved on load");
        assert!(!selector.is_selected("gone"));
        assert_eq!(
            selector.to_json(),
            "{\"selected_routes\":[\"a\",\"stale-net\"],\"deselected_routes\":[\"gone\"],\"deselect_all\":false}"
        );

        let routes = vec![subnet("a", "r-a")];
        let before = selector.clone();
        let err = selector.select("stale-net", &routes).unwrap_err();
        assert_eq!(err, RouteSelectorError::UnknownRoutes(ids(&["stale-net"])));
        assert_eq!(selector, before, "mutation validates against the live map");
    }

    #[test]
    fn json_accepts_null_and_empty_and_ignores_unknown_keys() {
        let fresh = RouteSelector::new();
        assert_eq!(RouteSelector::from_json("").expect("empty"), fresh);
        assert_eq!(RouteSelector::from_json("null").expect("null"), fresh);
        assert_eq!(RouteSelector::from_json("  null  ").expect("blank null"), fresh);

        // Unknown keys are ignored so a newer writer cannot wipe the preference.
        let loaded = RouteSelector::from_json(
            "{\"selected_routes\":[\"a\"],\"future_field\":7,\"nested\":{\"x\":1}}",
        )
        .expect("unknown keys");
        assert!(loaded.is_selected("a"));
        assert_eq!(
            loaded.to_json(),
            "{\"selected_routes\":[\"a\"],\"deselected_routes\":[],\"deselect_all\":false}"
        );

        // Duplicate known keys and wrong types are loud errors.
        assert!(RouteSelector::from_json("{\"deselect_all\":true,\"deselect_all\":false}").is_err());
        assert!(RouteSelector::from_json("{\"selected_routes\":{}}").is_err());
        assert!(RouteSelector::from_json("{\"deselected_routes\":[1]}").is_err());
        assert!(RouteSelector::from_json("{\"deselect_all\":1}").is_err());
        assert!(RouteSelector::from_json("[]").is_err());
        assert!(RouteSelector::from_json("{").is_err());
    }

    #[test]
    fn deselect_all_covers_future_networks_with_explicit_selection_as_exception() {
        let routes = vec![subnet("a", "r-a"), subnet("b", "r-b")];
        let mut selector = RouteSelector::new();
        selector.deselect_all();
        assert!(selector.is_deselect_all());
        assert!(!selector.is_selected("a"));
        assert!(!selector.is_selected("future"), "the flag covers networks not in the map yet");

        // An explicit pick is the exception: it clears the flag and marks the
        // remaining known networks deselected (upstream replace branch).
        selector.select("a", &routes).expect("known");
        assert!(!selector.is_deselect_all());
        assert!(selector.is_selected("a"));
        assert!(!selector.is_selected("b"));
        assert!(selector.is_selected("future"));
    }

    #[test]
    fn select_all_resets_lists_and_flag() {
        let routes = vec![subnet("a", "r-a")];
        let mut selector = RouteSelector::new();
        selector.deselect_all();
        selector.deselect_routes(&ids(&["a"]), &known_net_ids(&routes)).expect("no-op under flag");

        selector.select_all();
        assert!(!selector.is_deselect_all());
        assert!(selector.selected_routes().is_empty());
        assert!(selector.deselected_routes().is_empty());
        assert!(selector.is_selected("a"));
        assert!(selector.is_selected("future"));

        // Also resets a per-ID selection back to default-on.
        let mut picked = RouteSelector::new();
        picked.deselect("a", &routes).expect("known");
        picked.select_all();
        assert!(picked.is_selected("a"));
        assert_eq!(
            picked.to_json(),
            "{\"selected_routes\":[],\"deselected_routes\":[],\"deselect_all\":false}"
        );
    }

    /// Hand-written/stale state only (every mutation deletes the ID from the
    /// other set). Official resolution: the **deselected** map wins
    /// (upstream `isSelectedLocked` consults only `deselectedRoutes`).
    #[test]
    fn conflicting_selected_and_deselected_state_resolves_deselected_wins() {
        let mut selector = RouteSelector::from_json(
            "{\"selected_routes\":[\"x\"],\"deselected_routes\":[\"x\"],\"deselect_all\":false}",
        )
        .expect("loads");
        assert!(selector.has_user_selection("x"));
        assert!(!selector.is_selected("x"), "the explicit deselection wins");
        let routes = vec![subnet("x", "r-x"), exit("x-exit", "r-exit", false)];
        assert!(selector.filter_selected(&routes).iter().all(|r| r.net_id == "x-exit"));
        assert!(selector
            .filter_selected_exit_nodes_refs(&routes)
            .iter()
            .all(|r| r.net_id != "x"));

        // The conflict survives a reload verbatim instead of being normalized.
        assert_eq!(
            selector.to_json(),
            "{\"selected_routes\":[\"x\"],\"deselected_routes\":[\"x\"],\"deselect_all\":false}"
        );

        // A mutation resolves it deterministically.
        selector.select("x", &vec![subnet("x", "r-x")]).expect("known");
        assert!(selector.is_selected("x"));
        assert!(selector.deselected_routes().is_empty());
    }

    #[test]
    fn unknown_deselect_under_deselect_all_is_a_noop() {
        // Upstream `DeselectRoutes` returns before validating while the global
        // flag is set: the state is already all-off.
        let mut selector = RouteSelector::new();
        selector.deselect_all();
        let before = selector.clone();
        selector.deselect_routes(&ids(&["missing"]), &ids(&["a"])).expect("no-op");
        assert_eq!(selector, before);
    }

    #[test]
    fn exit_reconcile_picks_single_lexicographically_first_eligible_exit() {
        let routes = vec![
            exit("exit-b", "r-b", false),
            exit("exit-a", "r-a", false),
            subnet("lan", "r-lan"),
        ];
        let mut selector = RouteSelector::new();
        selector.reconcile_exit_nodes(&routes);
        assert!(selector.is_selected("exit-a"), "deterministic lexical pick");
        assert!(!selector.is_selected("exit-b"), "at most one exit NetID stays on");
        assert!(selector.is_selected("lan"), "non-exit selection is untouched");

        // The pick is stable regardless of map order.
        let mut reordered = routes.clone();
        reordered.reverse();
        let mut other = RouteSelector::new();
        other.reconcile_exit_nodes(&reordered);
        assert_eq!(other.to_json(), selector.to_json());
    }

    #[test]
    fn explicit_exit_selection_is_exclusive_and_overrides_skip_auto_apply() {
        let routes = vec![
            exit("exit-b", "r-b", false),
            exit("exit-a", "r-a", true),
            subnet("lan", "r-lan"),
        ];
        let mut selector = RouteSelector::new();
        selector.reconcile_exit_nodes(&routes);
        assert!(selector.is_selected("exit-b"), "only the auto-applicable exit is eligible");
        assert!(!selector.is_selected("exit-a"), "skip_auto_apply keeps it off without a user pick");

        // The explicit pick overrides the flag and turns the sibling off in the
        // same request.
        selector.select("exit-a", &routes).expect("known");
        assert!(selector.is_selected("exit-a"));
        assert!(!selector.is_selected("exit-b"), "the other known exit is deselected");
        assert!(selector.is_selected("lan"));
        assert_eq!(selector.filter_selected_exit_nodes(&routes).len(), 2);

        // The pick survives a reload and the next map reconciliation.
        let json = selector.to_json();
        let mut reloaded = RouteSelector::from_json(&json).expect("own document");
        reloaded.reconcile_exit_nodes(&routes);
        assert!(reloaded.is_selected("exit-a"));
        assert!(!reloaded.is_selected("exit-b"));
        assert_eq!(reloaded.to_json(), json);
    }

    #[test]
    fn select_all_reconciled_keeps_a_single_exit_node() {
        let routes = vec![
            exit("exit-b", "r-b", false),
            exit("exit-a", "r-a", false),
            subnet("lan", "r-lan"),
        ];
        let mut selector = RouteSelector::new();
        selector.select("exit-b", &routes).expect("known");

        selector.select_all_reconciled(&routes);
        assert!(selector.is_selected("lan"), "non-exit routes are all selected");
        assert!(selector.is_selected("exit-a"), "the deterministic management pick is active");
        assert!(!selector.is_selected("exit-b"), "select-all wiped the old pick, not turned on two");
    }

    #[test]
    fn disabled_exit_stays_off_while_subnet_keeps_default_selection() {
        // "Corp" is management-disabled (skip_auto_apply) but is not an exit:
        // SkipAutoApply is only consulted for exit nodes, so the subnet keeps the
        // default-on selection and no bypass is invented for it.
        let mut corp = subnet("corp", "r-corp");
        corp.skip_auto_apply = true;
        let routes = vec![corp, exit("exit-x", "r-exit", true)];
        let mut selector = RouteSelector::new();
        selector.reconcile_exit_nodes(&routes);

        assert!(!selector.is_selected("exit-x"), "a disabled exit is not auto-applied");
        let applied: Vec<&str> = selector
            .filter_selected_exit_nodes_refs(&routes)
            .iter()
            .map(|r| r.net_id.as_str())
            .collect();
        assert_eq!(applied, vec!["corp"], "the subnet is still returned by default");
        assert!(selector.filter_selected(&routes).iter().all(|r| r.net_id == "corp"));

        // Only an explicit selection turns the disabled exit on.
        selector.select("exit-x", &routes).expect("known");
        assert!(selector.is_selected("exit-x"));
        assert_eq!(selector.filter_selected_exit_nodes(&routes).len(), 2);
    }

    #[test]
    fn deselect_all_keeps_exits_off_across_reconcile() {
        let routes = vec![exit("exit-a", "r-a", false), subnet("lan", "r-lan")];
        let mut selector = RouteSelector::new();
        selector.deselect_all();
        let before = selector.clone();

        selector.reconcile_exit_nodes(&routes);
        assert_eq!(selector, before, "management auto-apply must not undo an explicit all-off");
        assert!(selector.filter_selected(&routes).is_empty());
        assert!(selector.filter_selected_exit_nodes(&routes).is_empty());
    }

    #[test]
    fn set_exclusive_exit_node_ignores_deselect_all_and_leaves_non_exits_alone() {
        let known = ids(&["lan", "exit-a", "exit-b"]);
        let exits = ids(&["exit-a", "exit-b"]);
        let mut selector = RouteSelector::new();
        selector.deselect_routes(&ids(&["lan"]), &known).expect("known");

        selector.set_exclusive_exit_node(Some("exit-b"), &exits);
        assert!(selector.is_selected("exit-b"));
        assert!(!selector.is_selected("exit-a"));
        assert!(!selector.is_selected("lan"), "non-exit state untouched");

        selector.set_exclusive_exit_node(None, &exits);
        assert!(!selector.is_selected("exit-a") && !selector.is_selected("exit-b"));
        assert!(!selector.is_selected("lan"), "turning exits off touches nothing else");

        let mut off = RouteSelector::new();
        off.deselect_all();
        let before = off.clone();
        off.set_exclusive_exit_node(Some("exit-a"), &exits);
        assert_eq!(off, before, "the global all-off policy wins");
    }

    #[test]
    fn logical_networks_group_ha_candidates_with_state() {
        let routes = vec![
            route("HostInternal", "id-200", "peer-a", 200, [192, 168, 50, 0], 24),
            route("HostInternal", "id-100", "peer-b", 100, [192, 168, 50, 0], 24),
            exit("exit-a", "id-exit", false),
        ];
        let mut selector = RouteSelector::new();
        selector.deselect("HostInternal", &routes).expect("known");

        let view = selector.logical_networks(&routes);
        assert_eq!(view.len(), 2);
        assert_eq!(view[0].net_id, "HostInternal");
        assert_eq!(view[0].candidate_count, 2);
        assert_eq!(
            view[0].prefixes,
            vec![Route::new_v4([192, 168, 50, 0], 24).expect("valid v4 test prefix")]
        );
        assert!(!view[0].enabled);
        assert!(!view[0].is_exit);
        assert!(view[0].auto_apply, "both HA candidates are auto-applicable");
        assert_eq!(view[1].net_id, "exit-a");
        assert_eq!(view[1].candidate_count, 1);
        assert!(view[1].enabled);
        assert!(view[1].is_exit);
        assert!(view[1].auto_apply);
        assert_eq!(
            view[1].prefixes,
            vec![Route::new_v4([0, 0, 0, 0], 0).expect("valid v4 test prefix")]
        );
    }

    /// `auto_apply` is the aggregate `reconcile_exit_nodes` uses: ANY candidate
    /// row without `skip_auto_apply` makes the whole group auto-applicable, and
    /// a group whose rows are all flagged reports false.
    #[test]
    fn logical_networks_auto_apply_aggregates_any_candidate() {
        let routes = vec![
            exit("exit-mixed", "id-skip", true),
            exit("exit-mixed", "id-auto", false),
            exit("exit-manual", "id-manual-1", true),
            exit("exit-manual", "id-manual-2", true),
        ];
        let view = RouteSelector::new().logical_networks(&routes);
        assert_eq!(view.len(), 2);
        assert_eq!(view[0].net_id, "exit-mixed");
        assert_eq!(view[0].candidate_count, 2);
        assert!(view[0].auto_apply, "one auto-applicable row is enough");
        assert_eq!(view[1].net_id, "exit-manual");
        assert!(!view[1].auto_apply, "every row is skip_auto_apply");
    }

    #[test]
    fn base_managed_routes_are_not_mutated_by_selection_or_filtering() {
        let routes = vec![
            route("HostInternal", "id-200", "peer-a", 200, [192, 168, 50, 0], 24),
            route("HostInternal", "id-100", "peer-b", 100, [192, 168, 50, 0], 24),
            exit("exit-a", "id-exit", false),
            subnet("lan", "id-lan"),
        ];
        let snapshot = routes.clone();

        let mut selector = RouteSelector::new();
        selector.reconcile_exit_nodes(&routes);
        selector.select("HostInternal", &routes).expect("known");
        selector.deselect("exit-a", &routes).expect("known");
        let _ = selector.filter_selected(&routes);
        let _ = selector.filter_selected_exit_nodes(&routes);
        let _ = selector.logical_networks(&routes);
        let _ = known_net_ids(&routes);
        let _ = exit_net_ids(&routes);
        assert_eq!(routes, snapshot, "the input map is read-only");

        // Filtering returns clones: mutating one cannot reach the base map.
        let mut cloned = selector.filter_selected(&routes);
        if let Some(first) = cloned.first_mut() {
            first.peer = "rewritten".into();
        }
        assert_eq!(routes, snapshot);
    }

    #[test]
    fn known_and_exit_net_id_helpers_are_sorted_and_deduplicated() {
        let routes = vec![subnet("b", "r-1"), exit("a", "r-2", false), subnet("b", "r-3")];
        assert_eq!(known_net_ids(&routes), ids(&["a", "b"]));
        assert_eq!(exit_net_ids(&routes), ids(&["a"]));
        assert!(is_exit_route(&routes[1], &routes));
        assert!(!is_exit_route(&routes[0], &routes));
        assert!(known_net_ids(&[]).is_empty());
        assert!(exit_net_ids(&[]).is_empty());
    }

    /// The start-config adapter (`from_value`) must accept/reject exactly what
    /// the text entry point does — it is the SAME validator, only skipping the
    /// redundant second parse of bytes the strict reader already parsed.
    #[test]
    fn from_value_matches_from_json_on_the_parsed_document() {
        let text = "{\"selected_routes\":[\"a\"],\"deselected_routes\":[\"b\"],\"deselect_all\":false}";
        let parsed = parse_document(text).expect("strict reader");
        assert_eq!(RouteSelector::from_value(&parsed).expect("parsed value"), RouteSelector::from_json(text).expect("text"));

        // `null` is the fresh selector in both forms; a non-object is loud.
        assert_eq!(RouteSelector::from_value(&Json::Null).expect("null"), RouteSelector::new());
        assert!(RouteSelector::from_value(&Json::Arr(vec![])).is_err());
        assert!(RouteSelector::from_value(&Json::Bool(true)).is_err());
        assert!(RouteSelector::from_value(&Json::Obj(vec![(
            "deselect_all".to_string(),
            Json::Num(1)
        )]))
        .is_err());
    }
}
