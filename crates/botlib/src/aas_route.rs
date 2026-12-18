//! AAS area and portal routing (`be_aas_route.c`).
//!
//! Precomputes area-contents travel flags, reversed reachability links,
//! intra-area travel time tables, portal max travel times, and reachability
//! pass-through areas from an immutable [`AasWorld`], then serves
//! lazy-cached intra-cluster and inter-cluster routing queries and route
//! prediction.

use std::collections::VecDeque;

use ioq3_qcommon::q_math::{vector_length, vector_subtract};

use crate::aas_world::{
    AREA_BRIDGE, AREA_DISABLED, AREACONTENTS_DONOTENTER, AREACONTENTS_LAVA, AREACONTENTS_NOTTEAM1,
    AREACONTENTS_NOTTEAM2, AREACONTENTS_SLIME, AREACONTENTS_WATER, AasWorld, AreaId, TFL_AIR,
    TFL_BRIDGE, TFL_DONOTENTER, TFL_LAVA, TFL_NOTTEAM1, TFL_NOTTEAM2, TFL_SLIME, TFL_WATER,
    TRAVEL_BARRIERJUMP, TRAVEL_GRAPPLEHOOK, TRAVEL_WALKOFFLEDGE, TRAVEL_WATERJUMP, TRAVELTYPE_MASK,
};

/// Route prediction stop event: no stop event occurred (`RSE_NONE`).
pub const RSE_NONE: i32 = 0;
/// Route prediction stop event: no route to goal (`RSE_NOROUTE`).
pub const RSE_NOROUTE: i32 = 1;
/// Route prediction stop event: stopped on travel type (`RSE_USETRAVELTYPE`).
pub const RSE_USETRAVELTYPE: i32 = 2;
/// Route prediction stop event: entered matching contents (`RSE_ENTERCONTENTS`).
pub const RSE_ENTERCONTENTS: i32 = 4;
/// Route prediction stop event: entered target area (`RSE_ENTERAREA`).
pub const RSE_ENTERAREA: i32 = 8;

/// Distance-to-travel-time factor for walking (`DISTANCEFACTOR_WALK`).
pub const DISTANCEFACTOR_WALK: f32 = 0.33_f32;
/// Distance-to-travel-time factor for crouching (`DISTANCEFACTOR_CROUCH`).
pub const DISTANCEFACTOR_CROUCH: f32 = 1.3_f32;
/// Distance-to-travel-time factor for swimming (`DISTANCEFACTOR_SWIM`).
pub const DISTANCEFACTOR_SWIM: f32 = 1.0_f32;

const MAX_REVERSED_REACH_PER_AREA: usize = 128;
const MAX_REACHABILITY_PASS_AREAS: usize = 32;

/// Whether an AAS area is enabled or disabled for routing (`AAS_EnableRoutingArea`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RoutingAreaState {
    /// Area is enabled for routing.
    Enabled,
    /// Area is disabled for routing (`AREA_DISABLED`).
    Disabled,
}

/// Result of predicting a route up to a stop event (`aas_predictroute_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasPredictRoute {
    /// Position at the end of movement prediction.
    pub endpos: [f32; 3],
    /// Area at the end of movement prediction.
    pub endarea: i32,
    /// Event that made the prediction stop (`RSE_*`).
    pub stopevent: i32,
    /// Contents at the end of movement prediction.
    pub endcontents: i32,
    /// End travel flags.
    pub endtravelflags: i32,
    /// Number of areas predicted ahead.
    pub numareas: i32,
    /// Time predicted ahead (in hundredths of a second).
    pub time: i32,
}

#[derive(Clone, Copy, Debug)]
struct ReversedLink {
    link_num: usize,
    area_num: i32,
}

#[derive(Clone, Debug)]
struct RoutingCache {
    cluster: i32,
    area_num: i32,
    start_travel_time: u16,
    travel_flags: i32,
    reachabilities: Vec<u8>,
    travel_times: Vec<u16>,
}

#[derive(Clone, Debug, Default)]
struct AreaUpdateNode {
    area_num: i32,
    tmp_travel_time: u16,
    area_travel_times_area: usize,
    area_travel_times_reach_offset: usize,
    use_zero_travel_times: bool,
    in_list: bool,
}

#[derive(Clone, Debug, Default)]
struct PortalUpdateNode {
    cluster: i32,
    area_num: i32,
    tmp_travel_time: u16,
    in_list: bool,
}

/// Stateful AAS routing engine initialized from an immutable [`AasWorld`].
#[derive(Debug)]
pub struct AasRouting<'a> {
    world: &'a AasWorld,
    area_flags: Vec<i32>,
    area_contents_travel_flags: Vec<i32>,
    reversed_reachability: Vec<Vec<ReversedLink>>,
    area_travel_times: Vec<Vec<Vec<u16>>>,
    portal_max_travel_times: Vec<i32>,
    reachability_areas: Vec<Vec<i32>>,
    cluster_area_cache: Vec<Vec<Vec<RoutingCache>>>,
    portal_cache: Vec<Vec<RoutingCache>>,
    area_update: Vec<AreaUpdateNode>,
    portal_update: Vec<PortalUpdateNode>,
}

impl<'a> AasRouting<'a> {
    /// Initialize all routing tables and empty caches for `world` (`AAS_InitRouting`).
    #[must_use]
    pub fn new(world: &'a AasWorld) -> Self {
        let data = world.data();
        let num_areas = data.areas.len();
        let num_clusters = data.clusters.len();
        let num_portals = data.portals.len();

        let area_flags: Vec<i32> = data.area_settings.iter().map(|s| s.area_flags).collect();
        let area_contents_travel_flags: Vec<i32> = data
            .area_settings
            .iter()
            .map(|s| compute_area_contents_travel_flags(s.contents, s.area_flags))
            .collect();

        let reversed_reachability = build_reversed_reachability(world);
        let area_travel_times = build_area_travel_times(world, &reversed_reachability);
        let portal_max_travel_times =
            build_portal_max_travel_times(world, &reversed_reachability, &area_travel_times);
        let reachability_areas = build_reachability_areas(world);

        let cluster_area_cache = data
            .clusters
            .iter()
            .map(|c| vec![Vec::new(); usize::try_from(c.num_areas).unwrap_or(0)])
            .collect();
        let portal_cache = vec![Vec::new(); num_areas];

        let max_reachability_areas = data
            .clusters
            .iter()
            .filter_map(|c| usize::try_from(c.num_reachability_areas).ok())
            .max()
            .unwrap_or(0);
        let area_update = vec![AreaUpdateNode::default(); max_reachability_areas];
        let portal_update = vec![PortalUpdateNode::default(); num_portals.saturating_add(1)];

        let _ = num_clusters;

        Self {
            world,
            area_flags,
            area_contents_travel_flags,
            reversed_reachability,
            area_travel_times,
            portal_max_travel_times,
            reachability_areas,
            cluster_area_cache,
            portal_cache,
            area_update,
            portal_update,
        }
    }

    /// Return the precomputed contents travel flags for `area` (`AAS_AreaContentsTravelFlags`).
    #[must_use]
    pub fn area_contents_travel_flags(&self, area: AreaId) -> i32 {
        self.area_contents_travel_flags
            .get(area.index())
            .copied()
            .unwrap_or(0)
    }

    /// Return the precomputed maximum travel time through `portal_num` (`AAS_PortalMaxTravelTime`).
    #[must_use]
    pub fn portal_max_travel_time(&self, portal_num: usize) -> i32 {
        self.portal_max_travel_times
            .get(portal_num)
            .copied()
            .unwrap_or(0)
    }

    /// Return the cluster-local area index for `area` inside `cluster` (`AAS_ClusterAreaNum`).
    #[must_use]
    pub fn cluster_area_num(&self, cluster: i32, area: AreaId) -> Option<usize> {
        let settings = self.world.area_settings(area)?;
        if settings.cluster > 0 {
            usize::try_from(settings.cluster_area_num).ok()
        } else {
            let portal_idx = usize::try_from(settings.cluster.unsigned_abs()).ok()?;
            let portal = self.world.data().portals.get(portal_idx)?;
            let side = usize::from(portal.front_cluster != cluster);
            usize::try_from(portal.cluster_area_num[side]).ok()
        }
    }

    /// Return the current routing state of `area` without modifying caches.
    #[must_use]
    pub fn routing_area_state(&self, area: AreaId) -> RoutingAreaState {
        let flags = self.area_flags.get(area.index()).copied().unwrap_or(0);
        if (flags & AREA_DISABLED) == 0 {
            RoutingAreaState::Enabled
        } else {
            RoutingAreaState::Disabled
        }
    }

    /// Enable or disable `area` for routing and return its previous state (`AAS_EnableRoutingArea`).
    pub fn enable_routing_area(
        &mut self,
        area: AreaId,
        state: RoutingAreaState,
    ) -> RoutingAreaState {
        let idx = area.index();
        let Some(flags_slot) = self.area_flags.get_mut(idx) else {
            return RoutingAreaState::Disabled;
        };
        let prev_disabled = (*flags_slot & AREA_DISABLED) != 0;
        match state {
            RoutingAreaState::Enabled => *flags_slot &= !AREA_DISABLED,
            RoutingAreaState::Disabled => *flags_slot |= AREA_DISABLED,
        }
        let now_disabled = (*flags_slot & AREA_DISABLED) != 0;
        if prev_disabled != now_disabled {
            self.remove_routing_cache_using_area(area);
        }
        if prev_disabled {
            RoutingAreaState::Disabled
        } else {
            RoutingAreaState::Enabled
        }
    }

    /// Compute travel time (in hundredths of a second) from `start` to `end` inside `area` (`AAS_AreaTravelTime`).
    #[must_use]
    pub fn area_travel_time(&self, area: AreaId, start: [f32; 3], end: [f32; 3]) -> u16 {
        area_travel_time_for_world(self.world, area, start, end)
    }

    /// Return the next reachability index for `area` after `reach_num` (`AAS_NextAreaReachability`).
    ///
    /// Pass `reach_num = 0` to get the first reachability index for `area`. Returns `0` when
    /// there are no more reachabilities or `reach_num` is invalid.
    #[must_use]
    pub fn next_area_reachability(&self, area: AreaId, reach_num: i32) -> i32 {
        let Some(settings) = self.world.area_settings(area) else {
            return 0;
        };
        if reach_num == 0 {
            return settings.first_reachable_area;
        }
        if reach_num < settings.first_reachable_area {
            return 0;
        }
        let next = reach_num.saturating_add(1);
        let limit = settings
            .first_reachable_area
            .saturating_add(settings.num_reachable_areas);
        if next >= limit { 0 } else { next }
    }

    /// Compute route travel time and first reachability index from `area` (`origin`) to `goal_area`
    /// (`AAS_AreaRouteToGoalArea`).
    ///
    /// Returns `Some((travel_time, reach_num))` if a route exists, or `None` otherwise.
    pub fn area_route_to_goal_area(
        &mut self,
        area: AreaId,
        origin: Option<[f32; 3]>,
        goal_area: AreaId,
        mut travel_flags: i32,
    ) -> Option<(i32, i32)> {
        if area == goal_area {
            return Some((1, 0));
        }
        let area_settings = self.world.area_settings(area)?;
        let goal_settings = self.world.area_settings(goal_area)?;
        if area_settings.num_reachable_areas == 0 || goal_settings.num_reachable_areas == 0 {
            return None;
        }
        if self.world.area_do_not_enter(area) || self.world.area_do_not_enter(goal_area) {
            travel_flags |= TFL_DONOTENTER;
        }

        let mut cluster_num = area_settings.cluster;
        let mut goal_cluster_num = goal_settings.cluster;

        if cluster_num < 0 && goal_cluster_num > 0 {
            if let Some(portal_idx) = usize::try_from(cluster_num.unsigned_abs()).ok()
                && let Some(portal) = self.world.data().portals.get(portal_idx)
                && (portal.front_cluster == goal_cluster_num
                    || portal.back_cluster == goal_cluster_num)
            {
                cluster_num = goal_cluster_num;
            }
        } else if cluster_num > 0
            && goal_cluster_num < 0
            && let Some(portal_idx) = usize::try_from(goal_cluster_num.unsigned_abs()).ok()
            && let Some(portal) = self.world.data().portals.get(portal_idx)
            && (portal.front_cluster == cluster_num || portal.back_cluster == cluster_num)
        {
            goal_cluster_num = cluster_num;
        }

        if cluster_num > 0
            && goal_cluster_num > 0
            && cluster_num == goal_cluster_num
            && let Some(route) = self.same_cluster_route(
                area,
                origin,
                goal_area,
                travel_flags,
                cluster_num,
                area_settings.first_reachable_area,
            )
        {
            return Some(route);
        }

        self.portal_route(
            area,
            origin,
            goal_area,
            travel_flags,
            area_settings.cluster,
            goal_settings.cluster,
            area_settings.first_reachable_area,
        )
    }

    fn same_cluster_route(
        &mut self,
        area: AreaId,
        origin: Option<[f32; 3]>,
        goal_area: AreaId,
        travel_flags: i32,
        cluster_num: i32,
        first_reachable_area: i32,
    ) -> Option<(i32, i32)> {
        let cluster_area_num = self.cluster_area_num(cluster_num, area)?;
        let cluster_idx = usize::try_from(cluster_num).ok()?;
        let cluster = self.world.data().clusters.get(cluster_idx)?;
        let num_reach_areas = usize::try_from(cluster.num_reachability_areas).ok()?;
        if cluster_area_num >= num_reach_areas {
            return None;
        }
        let (cached_tt, cached_reach_off) = {
            let area_cache = self.get_area_routing_cache(cluster_num, goal_area, travel_flags);
            (
                area_cache
                    .travel_times
                    .get(cluster_area_num)
                    .copied()
                    .unwrap_or(0),
                area_cache
                    .reachabilities
                    .get(cluster_area_num)
                    .copied()
                    .unwrap_or(0),
            )
        };
        if cached_tt == 0 {
            return None;
        }
        let reach_num = first_reachable_area.saturating_add(i32::from(cached_reach_off));
        let mut total_time = i32::from(cached_tt);
        if let Some(orig) = origin
            && let Some(reach_idx) = usize::try_from(reach_num).ok()
            && let Some(reach) = self.world.reachability(reach_idx)
        {
            total_time = total_time.saturating_add(i32::from(self.area_travel_time(
                area,
                orig,
                reach.start,
            )));
        }
        Some((total_time, reach_num))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal helper carrying pre-resolved cluster and area settings"
    )]
    fn portal_route(
        &mut self,
        area: AreaId,
        origin: Option<[f32; 3]>,
        goal_area: AreaId,
        travel_flags: i32,
        cluster_num: i32,
        mut goal_cluster_num: i32,
        first_reachable_area: i32,
    ) -> Option<(i32, i32)> {
        if goal_cluster_num < 0
            && let Some(portal_idx) = usize::try_from(goal_cluster_num.unsigned_abs()).ok()
            && let Some(portal) = self.world.data().portals.get(portal_idx)
        {
            goal_cluster_num = portal.front_cluster;
        }

        self.ensure_portal_routing_cache(goal_cluster_num, goal_area, travel_flags);

        if cluster_num < 0 {
            let portal_idx = usize::try_from(cluster_num.unsigned_abs()).ok()?;
            let portal_cache = self.find_portal_cache(goal_area, travel_flags)?;
            let tt = portal_cache
                .travel_times
                .get(portal_idx)
                .copied()
                .unwrap_or(0);
            let reach_off = portal_cache
                .reachabilities
                .get(portal_idx)
                .copied()
                .unwrap_or(0);
            let reach_num = first_reachable_area.saturating_add(i32::from(reach_off));
            return Some((i32::from(tt), reach_num));
        }

        let cluster_idx = usize::try_from(cluster_num).ok()?;
        let cluster = self.world.data().clusters.get(cluster_idx)?;
        let num_reach_areas = usize::try_from(cluster.num_reachability_areas).ok()?;
        let cluster_area_num = self.cluster_area_num(cluster_num, area)?;
        if cluster_area_num >= num_reach_areas {
            return None;
        }

        let portal_indices: Vec<i32> = self
            .world
            .cluster_portals(cluster_idx)
            .map_or_default(<[i32]>::to_vec);

        let mut best_time: u16 = 0;
        let mut best_reach_num: i32 = -1;
        let mut current_reach_num: i32 = 0;

        for portal_num_raw in portal_indices {
            let Ok(portal_num) = usize::try_from(portal_num_raw) else {
                continue;
            };
            let portal_tt = self
                .find_portal_cache(goal_area, travel_flags)
                .and_then(|pc| pc.travel_times.get(portal_num).copied())
                .unwrap_or(0);
            if portal_tt == 0 {
                continue;
            }
            let Some(portal) = self.world.data().portals.get(portal_num) else {
                continue;
            };
            let Some(portal_area) = self.world.area_id(portal.area_num) else {
                continue;
            };
            let (area_tt, reach_off) = {
                let area_cache =
                    self.get_area_routing_cache(cluster_num, portal_area, travel_flags);
                (
                    area_cache
                        .travel_times
                        .get(cluster_area_num)
                        .copied()
                        .unwrap_or(0),
                    area_cache
                        .reachabilities
                        .get(cluster_area_num)
                        .copied()
                        .unwrap_or(0),
                )
            };
            if area_tt == 0 {
                continue;
            }
            let portal_max = u16::try_from(self.portal_max_travel_time(portal_num)).unwrap_or(0);
            let mut t = portal_tt.wrapping_add(area_tt).wrapping_add(portal_max);
            if let Some(orig) = origin {
                current_reach_num = first_reachable_area.saturating_add(i32::from(reach_off));
                if let Some(reach_idx) = usize::try_from(current_reach_num).ok()
                    && let Some(reach) = self.world.reachability(reach_idx)
                {
                    t = t.wrapping_add(self.area_travel_time(area, orig, reach.start));
                }
            }
            if best_time == 0 || t < best_time {
                best_reach_num = current_reach_num;
                best_time = t;
            }
        }

        if best_reach_num < 0 {
            None
        } else {
            Some((i32::from(best_time), best_reach_num))
        }
    }

    /// Return the travel time from `area` (`origin`) to `goal_area` (`AAS_AreaTravelTimeToGoalArea`).
    ///
    /// Returns `0` when no route exists.
    pub fn area_travel_time_to_goal_area(
        &mut self,
        area: AreaId,
        origin: [f32; 3],
        goal_area: AreaId,
        travel_flags: i32,
    ) -> i32 {
        self.area_route_to_goal_area(area, Some(origin), goal_area, travel_flags)
            .map_or(0, |(travel_time, _)| travel_time)
    }

    /// Return the first reachability index from `area` (`origin`) toward `goal_area`
    /// (`AAS_AreaReachabilityToGoalArea`).
    ///
    /// Returns `0` when no route exists.
    pub fn area_reachability_to_goal_area(
        &mut self,
        area: AreaId,
        origin: [f32; 3],
        goal_area: AreaId,
        travel_flags: i32,
    ) -> i32 {
        self.area_route_to_goal_area(area, Some(origin), goal_area, travel_flags)
            .map_or(0, |(_, reach_num)| reach_num)
    }

    /// Predict a route from `area` (`origin`) toward `goal_area` until a stop event occurs
    /// (`AAS_PredictRoute`).
    ///
    /// Returns `true` if `goal_area` was reached or a stop event triggered, or `false` if no
    /// route exists or `max_areas` / `max_time` was exceeded.
    #[expect(
        clippy::too_many_arguments,
        reason = "matches C AAS_PredictRoute signature"
    )]
    pub fn predict_route(
        &mut self,
        route: &mut AasPredictRoute,
        area: AreaId,
        origin: [f32; 3],
        goal_area: AreaId,
        travel_flags: i32,
        max_areas: i32,
        max_time: i32,
        stop_event: i32,
        stop_contents: i32,
        stop_tfl: i32,
        stop_area_num: i32,
    ) -> bool {
        route.stopevent = RSE_NONE;
        route.endarea = goal_area.as_i32();
        route.endcontents = 0;
        route.endtravelflags = 0;
        route.endpos = origin;
        route.time = 0;

        let mut cur_area = area;
        let mut cur_origin = origin;
        let num_areas = i32::try_from(self.world.num_areas()).unwrap_or(i32::MAX);

        let mut i = 0_i32;
        while cur_area != goal_area && (max_areas == 0 || i < max_areas) && i < num_areas {
            let reach_num =
                self.area_reachability_to_goal_area(cur_area, cur_origin, goal_area, travel_flags);
            if reach_num == 0 {
                route.stopevent = RSE_NOROUTE;
                return false;
            }
            let Some(reach_idx) = usize::try_from(reach_num).ok() else {
                route.stopevent = RSE_NOROUTE;
                return false;
            };
            let Some(&reach) = self.world.reachability(reach_idx) else {
                route.stopevent = RSE_NOROUTE;
                return false;
            };

            let reach_tfl = AasWorld::travel_flag_for_type(reach.travel_type);
            if self.check_predict_stop_event(
                route,
                area,
                origin,
                cur_area,
                reach_idx,
                &reach,
                reach_tfl,
                stop_event,
                stop_contents,
                stop_tfl,
                stop_area_num,
            ) {
                return true;
            }

            route.time = route
                .time
                .saturating_add(i32::from(self.area_travel_time(area, origin, reach.start)))
                .saturating_add(i32::from(reach.travel_time));
            route.endarea = reach.area_num;
            route.endcontents = self
                .world
                .area_id(reach.area_num)
                .and_then(|id| self.world.area_settings(id))
                .map_or(0, |s| s.contents);
            route.endtravelflags = reach_tfl;
            route.endpos = reach.end;

            let Some(next_area) = self.world.area_id(reach.area_num) else {
                break;
            };
            cur_area = next_area;
            cur_origin = reach.end;

            if max_time != 0 && route.time > max_time {
                break;
            }
            i = i.saturating_add(1);
        }

        cur_area == goal_area
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "helper for stop-event checks in predict_route"
    )]
    fn check_predict_stop_event(
        &self,
        route: &mut AasPredictRoute,
        area: AreaId,
        origin: [f32; 3],
        cur_area: AreaId,
        reach_idx: usize,
        reach: &crate::aas_data::AasReachability,
        reach_tfl: i32,
        stop_event: i32,
        stop_contents: i32,
        stop_tfl: i32,
        stop_area_num: i32,
    ) -> bool {
        if (stop_event & RSE_USETRAVELTYPE) != 0 {
            if (reach_tfl & stop_tfl) != 0 {
                route.stopevent = RSE_USETRAVELTYPE;
                route.endarea = cur_area.as_i32();
                route.endcontents = self.world.area_settings(cur_area).map_or(0, |s| s.contents);
                route.endtravelflags = reach_tfl;
                route.endpos = reach.start;
                return true;
            }
            let next_area_tfl = self
                .world
                .area_id(reach.area_num)
                .map_or(0, |id| self.area_contents_travel_flags(id));
            if (next_area_tfl & stop_tfl) != 0 {
                route.stopevent = RSE_USETRAVELTYPE;
                route.endarea = reach.area_num;
                route.endcontents = self
                    .world
                    .area_id(reach.area_num)
                    .and_then(|id| self.world.area_settings(id))
                    .map_or(0, |s| s.contents);
                route.endtravelflags = next_area_tfl;
                route.endpos = reach.end;
                // Match C: AAS_PredictRoute uses initial `area` and `origin` here.
                route.time = route
                    .time
                    .saturating_add(i32::from(self.area_travel_time(area, origin, reach.start)))
                    .saturating_add(i32::from(reach.travel_time));
                return true;
            }
        }

        let pass_areas = self
            .reachability_areas
            .get(reach_idx)
            .map_or(&[][..], Vec::as_slice);
        for j in 0..=pass_areas.len() {
            let test_area_num = if j >= pass_areas.len() {
                reach.area_num
            } else {
                pass_areas[j]
            };
            let test_contents = self
                .world
                .area_id(test_area_num)
                .and_then(|id| self.world.area_settings(id))
                .map_or(0, |s| s.contents);
            if (stop_event & RSE_ENTERCONTENTS) != 0 && (test_contents & stop_contents) != 0 {
                route.stopevent = RSE_ENTERCONTENTS;
                route.endarea = test_area_num;
                route.endcontents = test_contents;
                route.endpos = reach.end;
                route.time = route
                    .time
                    .saturating_add(i32::from(self.area_travel_time(area, origin, reach.start)))
                    .saturating_add(i32::from(reach.travel_time));
                return true;
            }
            if (stop_event & RSE_ENTERAREA) != 0 && test_area_num == stop_area_num {
                route.stopevent = RSE_ENTERAREA;
                route.endarea = test_area_num;
                route.endcontents = test_contents;
                route.endpos = reach.start;
                return true;
            }
        }
        false
    }

    fn remove_routing_cache_in_cluster(&mut self, cluster_num: i32) {
        let Ok(cluster_idx) = usize::try_from(cluster_num) else {
            return;
        };
        if let Some(slots) = self.cluster_area_cache.get_mut(cluster_idx) {
            for slot in slots {
                slot.clear();
            }
        }
    }

    fn remove_routing_cache_using_area(&mut self, area: AreaId) {
        let Some(settings) = self.world.area_settings(area) else {
            return;
        };
        let cluster_num = settings.cluster;
        if cluster_num > 0 {
            self.remove_routing_cache_in_cluster(cluster_num);
        } else if let Ok(portal_idx) = usize::try_from(cluster_num.unsigned_abs())
            && let Some(portal) = self.world.data().portals.get(portal_idx)
        {
            self.remove_routing_cache_in_cluster(portal.front_cluster);
            self.remove_routing_cache_in_cluster(portal.back_cluster);
        }
        for slot in &mut self.portal_cache {
            slot.clear();
        }
    }

    fn get_area_routing_cache(
        &mut self,
        cluster_num: i32,
        area: AreaId,
        travel_flags: i32,
    ) -> &RoutingCache {
        let cluster_area_num = self.cluster_area_num(cluster_num, area).unwrap_or(0);
        let cluster_idx = usize::try_from(cluster_num).unwrap_or(0);

        let existing_pos = self
            .cluster_area_cache
            .get(cluster_idx)
            .and_then(|areas| areas.get(cluster_area_num))
            .and_then(|caches| caches.iter().position(|c| c.travel_flags == travel_flags));

        if existing_pos.is_none() {
            let num_reach_areas = self
                .world
                .data()
                .clusters
                .get(cluster_idx)
                .and_then(|c| usize::try_from(c.num_reachability_areas).ok())
                .unwrap_or(0);
            let mut cache = RoutingCache {
                cluster: cluster_num,
                area_num: area.as_i32(),
                start_travel_time: 1,
                travel_flags,
                reachabilities: vec![0; num_reach_areas],
                travel_times: vec![0; num_reach_areas],
            };
            self.update_area_routing_cache(&mut cache);
            self.cluster_area_cache[cluster_idx][cluster_area_num].push(cache);
        }

        let pos = self.cluster_area_cache[cluster_idx][cluster_area_num]
            .iter()
            .position(|c| c.travel_flags == travel_flags)
            .unwrap_or(0);
        &self.cluster_area_cache[cluster_idx][cluster_area_num][pos]
    }

    fn update_area_routing_cache(&mut self, area_cache: &mut RoutingCache) {
        let Ok(cluster_idx) = usize::try_from(area_cache.cluster) else {
            return;
        };
        let Some(cluster_data) = self.world.data().clusters.get(cluster_idx) else {
            return;
        };
        let Ok(num_reach_areas) = usize::try_from(cluster_data.num_reachability_areas) else {
            return;
        };
        let Some(goal_area) = self.world.area_id(area_cache.area_num) else {
            return;
        };
        let Some(start_cluster_area_num) = self.cluster_area_num(area_cache.cluster, goal_area)
        else {
            return;
        };
        if start_cluster_area_num >= num_reach_areas {
            return;
        }

        let bad_travel_flags = !area_cache.travel_flags;

        let start_node = &mut self.area_update[start_cluster_area_num];
        start_node.area_num = area_cache.area_num;
        start_node.tmp_travel_time = area_cache.start_travel_time;
        start_node.use_zero_travel_times = true;
        start_node.in_list = false;

        area_cache.travel_times[start_cluster_area_num] = area_cache.start_travel_time;

        let mut queue = VecDeque::new();
        queue.push_back(start_cluster_area_num);

        while let Some(cur_ca_num) = queue.pop_front() {
            self.relax_reversed_reachabilities(
                area_cache,
                num_reach_areas,
                bad_travel_flags,
                cur_ca_num,
                &mut queue,
            );
        }
    }

    fn relax_reversed_reachabilities(
        &mut self,
        area_cache: &mut RoutingCache,
        num_reach_areas: usize,
        bad_travel_flags: i32,
        cur_ca_num: usize,
        queue: &mut VecDeque<usize>,
    ) {
        let (cur_area_num, cur_tmp_tt, use_zero, tt_area, tt_reach_off) = {
            let cur = &mut self.area_update[cur_ca_num];
            cur.in_list = false;
            (
                cur.area_num,
                cur.tmp_travel_time,
                cur.use_zero_travel_times,
                cur.area_travel_times_area,
                cur.area_travel_times_reach_offset,
            )
        };

        let Ok(cur_area_idx) = usize::try_from(cur_area_num) else {
            return;
        };
        let Some(rev_links) = self.reversed_reachability.get(cur_area_idx) else {
            return;
        };

        for (i, rev_link) in rev_links.iter().enumerate() {
            let Some(reach) = self.world.reachability(rev_link.link_num) else {
                continue;
            };
            if (AasWorld::travel_flag_for_type(reach.travel_type) & bad_travel_flags) != 0 {
                continue;
            }
            let Ok(reach_target_idx) = usize::try_from(reach.area_num) else {
                continue;
            };
            if (self.area_flags.get(reach_target_idx).copied().unwrap_or(0) & AREA_DISABLED) != 0 {
                continue;
            }
            if (self
                .area_contents_travel_flags
                .get(reach_target_idx)
                .copied()
                .unwrap_or(0)
                & bad_travel_flags)
                != 0
            {
                continue;
            }

            let next_area_num = rev_link.area_num;
            let Some(next_area) = self.world.area_id(next_area_num) else {
                continue;
            };
            let Some(next_settings) = self.world.area_settings(next_area) else {
                continue;
            };
            if next_settings.cluster > 0 && next_settings.cluster != area_cache.cluster {
                continue;
            }
            let Some(next_ca_num) = self.cluster_area_num(area_cache.cluster, next_area) else {
                continue;
            };
            if next_ca_num >= num_reach_areas {
                continue;
            }

            let intra_tt = if use_zero {
                0
            } else {
                self.area_travel_times
                    .get(tt_area)
                    .and_then(|reaches| reaches.get(tt_reach_off))
                    .and_then(|links| links.get(i))
                    .copied()
                    .unwrap_or(0)
            };

            let t = cur_tmp_tt
                .wrapping_add(intra_tt)
                .wrapping_add(reach.travel_time);

            if area_cache.travel_times[next_ca_num] == 0 || area_cache.travel_times[next_ca_num] > t
            {
                let reach_offset_i32 = rev_link.link_num.saturating_sub(
                    usize::try_from(next_settings.first_reachable_area).unwrap_or(0),
                );
                area_cache.travel_times[next_ca_num] = t;
                area_cache.reachabilities[next_ca_num] =
                    u8::try_from(reach_offset_i32).unwrap_or(0);

                let next_node = &mut self.area_update[next_ca_num];
                next_node.area_num = next_area_num;
                next_node.tmp_travel_time = t;
                next_node.area_travel_times_area = next_area.index();
                next_node.area_travel_times_reach_offset = reach_offset_i32;
                next_node.use_zero_travel_times = false;
                if !next_node.in_list {
                    next_node.in_list = true;
                    queue.push_back(next_ca_num);
                }
            }
        }
    }

    fn find_portal_cache(&self, area: AreaId, travel_flags: i32) -> Option<&RoutingCache> {
        self.portal_cache
            .get(area.index())?
            .iter()
            .find(|c| c.travel_flags == travel_flags)
    }

    fn ensure_portal_routing_cache(&mut self, cluster_num: i32, area: AreaId, travel_flags: i32) {
        if self.find_portal_cache(area, travel_flags).is_some() {
            return;
        }
        let num_portals = self.world.data().portals.len();
        let mut cache = RoutingCache {
            cluster: cluster_num,
            area_num: area.as_i32(),
            start_travel_time: 1,
            travel_flags,
            reachabilities: vec![0; num_portals],
            travel_times: vec![0; num_portals],
        };
        self.update_portal_routing_cache(&mut cache);
        self.portal_cache[area.index()].push(cache);
    }

    fn update_portal_routing_cache(&mut self, portal_cache: &mut RoutingCache) {
        let num_portals = self.world.data().portals.len();
        let init_idx = num_portals;
        self.portal_update[init_idx] = PortalUpdateNode {
            cluster: portal_cache.cluster,
            area_num: portal_cache.area_num,
            tmp_travel_time: portal_cache.start_travel_time,
            in_list: false,
        };

        if let Some(area_id) = self.world.area_id(portal_cache.area_num)
            && let Some(settings) = self.world.area_settings(area_id)
            && settings.cluster < 0
            && let Ok(portal_idx) = usize::try_from(settings.cluster.unsigned_abs())
            && let Some(slot) = portal_cache.travel_times.get_mut(portal_idx)
        {
            *slot = portal_cache.start_travel_time;
        }

        let mut queue = VecDeque::new();
        queue.push_back(init_idx);

        while let Some(cur_idx) = queue.pop_front() {
            let (cur_cluster, cur_area_num, cur_tmp_tt) = {
                let cur = &mut self.portal_update[cur_idx];
                cur.in_list = false;
                (cur.cluster, cur.area_num, cur.tmp_travel_time)
            };

            let Ok(cluster_idx) = usize::try_from(cur_cluster) else {
                continue;
            };
            let Some(cluster) = self.world.data().clusters.get(cluster_idx) else {
                continue;
            };
            let Ok(num_reach_areas) = usize::try_from(cluster.num_reachability_areas) else {
                continue;
            };
            let Some(cur_area_id) = self.world.area_id(cur_area_num) else {
                continue;
            };
            let portal_indices: Vec<i32> = self
                .world
                .cluster_portals(cluster_idx)
                .map_or_default(<[i32]>::to_vec);

            // Ensure area routing cache for (cur_cluster, cur_area_id, travel_flags) exists,
            // then read travel times from it.
            let travel_times_snapshot: Vec<u16> = self
                .get_area_routing_cache(cur_cluster, cur_area_id, portal_cache.travel_flags)
                .travel_times
                .clone();

            for portal_num_raw in portal_indices {
                let Ok(portal_num) = usize::try_from(portal_num_raw) else {
                    continue;
                };
                let Some(&portal) = self.world.data().portals.get(portal_num) else {
                    continue;
                };
                if portal.area_num == cur_area_num {
                    continue;
                }
                let Some(portal_area_id) = self.world.area_id(portal.area_num) else {
                    continue;
                };
                let Some(cluster_area_num) = self.cluster_area_num(cur_cluster, portal_area_id)
                else {
                    continue;
                };
                if cluster_area_num >= num_reach_areas {
                    continue;
                }
                let mut t = travel_times_snapshot
                    .get(cluster_area_num)
                    .copied()
                    .unwrap_or(0);
                if t == 0 {
                    continue;
                }
                t = t.wrapping_add(cur_tmp_tt);

                if portal_cache.travel_times[portal_num] == 0
                    || portal_cache.travel_times[portal_num] > t
                {
                    portal_cache.travel_times[portal_num] = t;
                    let next_cluster = if portal.front_cluster == cur_cluster {
                        portal.back_cluster
                    } else {
                        portal.front_cluster
                    };
                    let portal_max =
                        u16::try_from(self.portal_max_travel_time(portal_num)).unwrap_or(0);
                    let next_node = &mut self.portal_update[portal_num];
                    next_node.cluster = next_cluster;
                    next_node.area_num = portal.area_num;
                    next_node.tmp_travel_time = t.wrapping_add(portal_max);
                    if !next_node.in_list {
                        next_node.in_list = true;
                        queue.push_back(portal_num);
                    }
                }
            }
        }
    }
}

const fn compute_area_contents_travel_flags(contents: i32, area_flags: i32) -> i32 {
    let mut tfl = 0_i32;
    if (contents & AREACONTENTS_WATER) != 0 {
        tfl |= TFL_WATER;
    } else if (contents & AREACONTENTS_SLIME) != 0 {
        tfl |= TFL_SLIME;
    } else if (contents & AREACONTENTS_LAVA) != 0 {
        tfl |= TFL_LAVA;
    } else {
        tfl |= TFL_AIR;
    }
    if (contents & AREACONTENTS_DONOTENTER) != 0 {
        tfl |= TFL_DONOTENTER;
    }
    if (contents & AREACONTENTS_NOTTEAM1) != 0 {
        tfl |= TFL_NOTTEAM1;
    }
    if (contents & AREACONTENTS_NOTTEAM2) != 0 {
        tfl |= TFL_NOTTEAM2;
    }
    if (area_flags & AREA_BRIDGE) != 0 {
        tfl |= TFL_BRIDGE;
    }
    tfl
}

fn build_reversed_reachability(world: &AasWorld) -> Vec<Vec<ReversedLink>> {
    let num_areas = world.num_areas();
    let mut reversed = vec![Vec::new(); num_areas];

    for area_idx in 1..num_areas {
        let Some(area) = world.area_id(i32::try_from(area_idx).unwrap_or(0)) else {
            continue;
        };
        let Some(settings) = world.area_settings(area) else {
            continue;
        };
        let Ok(first) = usize::try_from(settings.first_reachable_area) else {
            continue;
        };
        let Ok(count) = usize::try_from(settings.num_reachable_areas) else {
            continue;
        };
        let limit = count.min(MAX_REVERSED_REACH_PER_AREA);
        for n in 0..limit {
            let link_num = first.saturating_add(n);
            let Some(reach) = world.reachability(link_num) else {
                continue;
            };
            let Ok(target_idx) = usize::try_from(reach.area_num) else {
                continue;
            };
            if let Some(slot) = reversed.get_mut(target_idx) {
                slot.push(ReversedLink {
                    link_num,
                    area_num: area.as_i32(),
                });
            }
        }
    }

    // C prepends each new link to the head of the singly-linked list; reversing
    // preserves the exact iteration order (and tie-breaking in UpdateAreaRoutingCache).
    for links in &mut reversed {
        links.reverse();
    }
    reversed
}

fn build_area_travel_times(
    world: &AasWorld,
    reversed_reachability: &[Vec<ReversedLink>],
) -> Vec<Vec<Vec<u16>>> {
    let num_areas = world.num_areas();
    let mut table = Vec::with_capacity(num_areas);

    for area_idx in 0..num_areas {
        let Some(area) = AreaId::from_usize(area_idx) else {
            table.push(Vec::new());
            continue;
        };
        let Some(settings) = world.area_settings(area) else {
            table.push(Vec::new());
            continue;
        };
        let Ok(first) = usize::try_from(settings.first_reachable_area) else {
            table.push(Vec::new());
            continue;
        };
        let Ok(num_reaches) = usize::try_from(settings.num_reachable_areas) else {
            table.push(Vec::new());
            continue;
        };
        let rev_links = reversed_reachability
            .get(area_idx)
            .map_or(&[][..], Vec::as_slice);
        let mut reaches = Vec::with_capacity(num_reaches);
        for l in 0..num_reaches {
            let Some(reach) = world.reachability(first.saturating_add(l)) else {
                reaches.push(vec![0; rev_links.len()]);
                continue;
            };
            let mut times = Vec::with_capacity(rev_links.len());
            for rev_link in rev_links {
                let end = world
                    .reachability(rev_link.link_num)
                    .map_or([0.0; 3], |r| r.end);
                times.push(area_travel_time_for_world(world, area, end, reach.start));
            }
            reaches.push(times);
        }
        table.push(reaches);
    }

    table
}

fn build_portal_max_travel_times(
    world: &AasWorld,
    reversed_reachability: &[Vec<ReversedLink>],
    area_travel_times: &[Vec<Vec<u16>>],
) -> Vec<i32> {
    world
        .data()
        .portals
        .iter()
        .map(|portal| {
            let Ok(area_idx) = usize::try_from(portal.area_num) else {
                return 0;
            };
            let Some(area) = AreaId::from_usize(area_idx) else {
                return 0;
            };
            let Some(settings) = world.area_settings(area) else {
                return 0;
            };
            let num_reaches = usize::try_from(settings.num_reachable_areas).unwrap_or(0);
            let num_rev = reversed_reachability.get(area_idx).map_or(0, Vec::len);
            let mut max_t = 0_i32;
            for l in 0..num_reaches {
                for n in 0..num_rev {
                    let t = i32::from(
                        area_travel_times
                            .get(area_idx)
                            .and_then(|r| r.get(l))
                            .and_then(|links| links.get(n))
                            .copied()
                            .unwrap_or(0),
                    );
                    if t > max_t {
                        max_t = t;
                    }
                }
            }
            max_t
        })
        .collect()
}

fn build_reachability_areas(world: &AasWorld) -> Vec<Vec<i32>> {
    world
        .data()
        .reachability
        .iter()
        .map(|reach| {
            let traced = match reach.travel_type & TRAVELTYPE_MASK {
                TRAVEL_BARRIERJUMP | TRAVEL_WATERJUMP => {
                    let mut end = reach.start;
                    end[2] = reach.end[2];
                    world.trace_areas(reach.start, end, MAX_REACHABILITY_PASS_AREAS)
                }
                TRAVEL_WALKOFFLEDGE => {
                    let mut start = reach.end;
                    start[2] = reach.start[2];
                    world.trace_areas(start, reach.end, MAX_REACHABILITY_PASS_AREAS)
                }
                TRAVEL_GRAPPLEHOOK => {
                    world.trace_areas(reach.start, reach.end, MAX_REACHABILITY_PASS_AREAS)
                }
                _ => Vec::new(),
            };
            traced
                .into_iter()
                .map(|(area_id, _)| area_id.as_i32())
                .collect()
        })
        .collect()
}

fn area_travel_time_for_world(
    world: &AasWorld,
    area: AreaId,
    start: [f32; 3],
    end: [f32; 3],
) -> u16 {
    let dir = vector_subtract(&start, &end);
    let mut dist = vector_length(&dir);
    if world.area_crouch(area) {
        dist *= DISTANCEFACTOR_CROUCH;
    } else if world.area_swim(area) {
        dist *= DISTANCEFACTOR_SWIM;
    } else {
        dist *= DISTANCEFACTOR_WALK;
    }
    trunc_nonneg_f32_to_travel_time(dist)
}

/// Convert a non-negative `f32` distance to a C `(unsigned short int)(int)dist`
/// clamped to at least `1` when `intdist <= 0`, without `as` casts or `unsafe`.
fn trunc_nonneg_f32_to_travel_time(dist: f32) -> u16 {
    if !dist.is_finite() || dist < 1.0 {
        return 1;
    }
    let bits = dist.to_bits();
    let exp = (bits >> 23) & 0xff;
    if exp < 127 {
        return 1;
    }
    let shift = exp - 127;
    if shift >= 31 {
        return 1;
    }
    let mantissa = (bits & 0x007f_ffff) | 0x0080_0000;
    let int_val = if shift <= 23 {
        mantissa >> (23 - shift)
    } else {
        mantissa << (shift - 23)
    };
    let low16 = u16::try_from(int_val & 0xffff).unwrap_or(0);
    if low16 == 0 && int_val == 0 { 1 } else { low16 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trunc_travel_time_matches_c_int_cast() {
        let cases = [
            (-5.0_f32, 1_u16),
            (0.0, 1),
            (0.999, 1),
            (1.0, 1),
            (1.999, 1),
            (2.5, 2),
            (42.9, 42),
            (65535.9, 65535),
            (f32::NAN, 1),
        ];
        for (input, expected) in cases {
            assert_eq!(
                trunc_nonneg_f32_to_travel_time(input),
                expected,
                "input: {input:?}"
            );
        }
    }
}
