//! AAS alternative route goals (`be_aas_routealt.c`).
//!
//! Identifies midrange candidate areas between a start position and goal area,
//! flood-fills face-connected midrange clusters, and returns the area closest to
//! each cluster's geometric center as an alternative route waypoint.

use ioq3_qcommon::q_math::{vector_add, vector_length, vector_subtract};

use crate::aas_route::AasRouting;
use crate::aas_world::{AREACONTENTS_CLUSTERPORTAL, AREACONTENTS_VIEWPORTAL, AasWorld, AreaId};

/// Select all midrange areas regardless of portal contents (`ALTROUTEGOAL_ALL`).
pub const ALTROUTEGOAL_ALL: i32 = 1;
/// Select midrange areas marked `AREACONTENTS_CLUSTERPORTAL` (`ALTROUTEGOAL_CLUSTERPORTALS`).
pub const ALTROUTEGOAL_CLUSTERPORTALS: i32 = 2;
/// Select midrange areas marked `AREACONTENTS_VIEWPORTAL` (`ALTROUTEGOAL_VIEWPORTALS`).
pub const ALTROUTEGOAL_VIEWPORTALS: i32 = 4;

/// Alternative route waypoint returned by [`AlternativeRouting::alternative_route_goals`]
/// (`aas_altroutegoal_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasAltRouteGoal {
    /// Center of the chosen alternative route area.
    pub origin: [f32; 3],
    /// AAS area number of the chosen alternative route area.
    pub area_num: i32,
    /// Travel time from `start` to this area in hundredths of a second.
    pub start_travel_time: u16,
    /// Travel time from this area to `goal_area` in hundredths of a second.
    pub goal_travel_time: u16,
    /// Additional travel time relative to the direct route (`(start + goal) - direct`,
    /// wrapping modulo `u16::MAX + 1` to match C `unsigned short`).
    pub extra_travel_time: u16,
}

#[derive(Clone, Copy, Debug, Default)]
struct MidrangeArea {
    valid: bool,
    start_time: u16,
    goal_time: u16,
}

/// Reusable working state for alternative route goal search (`be_aas_routealt.c`).
///
/// Replaces the C module globals (`midrangeareas`, `clusterareas`, `numclusterareas`)
/// initialized by `AAS_InitAlternativeRouting` and released by
/// `AAS_ShutdownAlternativeRouting`.
#[derive(Clone, Debug, Default)]
pub struct AlternativeRouting {
    midrange_areas: Vec<MidrangeArea>,
    cluster_areas: Vec<usize>,
    flood_stack: Vec<(usize, usize)>,
}

impl AlternativeRouting {
    /// Preallocate alternative-routing scratch buffers for `world`
    /// (`AAS_InitAlternativeRouting`).
    #[must_use]
    pub fn new(world: &AasWorld) -> Self {
        let num_areas = world.num_areas();
        Self {
            midrange_areas: vec![MidrangeArea::default(); num_areas],
            cluster_areas: Vec::with_capacity(num_areas),
            flood_stack: Vec::with_capacity(num_areas),
        }
    }

    /// Clear and release internal scratch buffers (`AAS_ShutdownAlternativeRouting`).
    pub fn shutdown(&mut self) {
        self.midrange_areas.clear();
        self.midrange_areas.shrink_to_fit();
        self.cluster_areas.clear();
        self.cluster_areas.shrink_to_fit();
        self.flood_stack.clear();
        self.flood_stack.shrink_to_fit();
    }

    /// Compute up to `max_alt_route_goals` alternative route goals from `start` in `start_area`
    /// to `goal_area` (`AAS_AlternativeRouteGoals`).
    ///
    /// Returns an empty `Vec` when `max_alt_route_goals == 0` or no midrange areas qualify.
    #[expect(
        clippy::too_many_arguments,
        reason = "matches C AAS_AlternativeRouteGoals parameter list"
    )]
    pub fn alternative_route_goals(
        &mut self,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        start: [f32; 3],
        start_area: AreaId,
        goal_area: AreaId,
        travel_flags: i32,
        max_alt_route_goals: usize,
        goal_type: i32,
    ) -> Vec<AasAltRouteGoal> {
        if max_alt_route_goals == 0 {
            return Vec::new();
        }

        let goal_travel_time =
            routing.area_travel_time_to_goal_area(start_area, start, goal_area, travel_flags);

        let num_areas = world.num_areas();
        self.midrange_areas.clear();
        self.midrange_areas
            .resize(num_areas, MidrangeArea::default());

        let goal_travel_time_f = i32_to_f32(goal_travel_time);
        let max_start_time = 1.1_f32 * goal_travel_time_f;
        let max_goal_time = 0.8_f32 * goal_travel_time_f;

        for area_idx in 1..num_areas {
            let Some(area_id) = AreaId::from_usize(area_idx) else {
                continue;
            };
            let Some(settings) = world.area_settings(area_id) else {
                continue;
            };
            if !matches_goal_type(goal_type, settings.contents) {
                continue;
            }
            if world.area_reachability_count(area_id) == 0 {
                continue;
            }

            let start_time =
                routing.area_travel_time_to_goal_area(start_area, start, area_id, travel_flags);
            if start_time == 0 || i32_to_f32(start_time) > max_start_time {
                continue;
            }

            // C calls `AAS_AreaTravelTimeToGoalArea(i, NULL, goalareanum, travelflags)`.
            let goal_time = routing
                .area_route_to_goal_area(area_id, None, goal_area, travel_flags)
                .map_or(0, |(travel_time, _)| travel_time);
            if goal_time == 0 || i32_to_f32(goal_time) > max_goal_time {
                continue;
            }

            if let Some(slot) = self.midrange_areas.get_mut(area_idx) {
                slot.valid = true;
                slot.start_time = i32_to_u16_wrapping(start_time);
                slot.goal_time = i32_to_u16_wrapping(goal_time);
            }
        }

        let mut alt_route_goals = Vec::new();
        let areas = &world.data().areas;

        for area_idx in 1..num_areas {
            if !self.midrange_areas.get(area_idx).is_some_and(|m| m.valid) {
                continue;
            }

            self.flood_cluster(world, area_idx);

            let mut mid = [0.0_f32; 3];
            for &cluster_area in &self.cluster_areas {
                if let Some(area) = areas.get(cluster_area) {
                    mid = vector_add(&mid, &area.center);
                }
            }
            if let Ok(cluster_len) = u32::try_from(self.cluster_areas.len())
                && cluster_len > 0
            {
                // C expands `VectorScale(mid, 1.0 / numclusterareas, mid)` in double precision
                // and rounds each component back to `float`.
                let inv_count = 1.0_f64 / f64::from(cluster_len);
                mid = [
                    f64_to_f32(f64::from(mid[0]) * inv_count),
                    f64_to_f32(f64::from(mid[1]) * inv_count),
                    f64_to_f32(f64::from(mid[2]) * inv_count),
                ];
            }

            let mut best_dist = 999_999.0_f32;
            let mut best_area_num = 0_usize;
            for &cluster_area in &self.cluster_areas {
                if let Some(area) = areas.get(cluster_area) {
                    let dir = vector_subtract(&mid, &area.center);
                    let dist = vector_length(&dir);
                    if dist < best_dist {
                        best_dist = dist;
                        best_area_num = cluster_area;
                    }
                }
            }

            let origin = areas.get(best_area_num).map_or([0.0; 3], |a| a.center);
            let midrange = self
                .midrange_areas
                .get(best_area_num)
                .copied()
                .unwrap_or_default();
            let extra = i32::from(midrange.start_time)
                .wrapping_add(i32::from(midrange.goal_time))
                .wrapping_sub(goal_travel_time);

            alt_route_goals.push(AasAltRouteGoal {
                origin,
                area_num: i32::try_from(best_area_num).unwrap_or(0),
                start_travel_time: midrange.start_time,
                goal_travel_time: midrange.goal_time,
                extra_travel_time: i32_to_u16_wrapping(extra),
            });

            if alt_route_goals.len() >= max_alt_route_goals {
                break;
            }
        }

        alt_route_goals
    }

    /// Iterative pre-order DFS matching `AAS_AltRoutingFloodCluster_r` visit order exactly.
    fn flood_cluster(&mut self, world: &AasWorld, start_area_idx: usize) {
        self.cluster_areas.clear();
        self.flood_stack.clear();

        let Some(start_slot) = self.midrange_areas.get_mut(start_area_idx) else {
            return;
        };
        start_slot.valid = false;
        self.cluster_areas.push(start_area_idx);
        self.flood_stack.push((start_area_idx, 0));

        let data = world.data();
        while let Some((area_idx, face_offset)) = self.flood_stack.last_mut() {
            let current_area_idx = *area_idx;
            let Some(area) = data.areas.get(current_area_idx) else {
                self.flood_stack.pop();
                continue;
            };
            let Ok(first_face) = usize::try_from(area.first_face) else {
                self.flood_stack.pop();
                continue;
            };
            let Ok(num_faces) = usize::try_from(area.num_faces) else {
                self.flood_stack.pop();
                continue;
            };
            let Ok(current_area_i32) = i32::try_from(current_area_idx) else {
                self.flood_stack.pop();
                continue;
            };

            let mut descended = None;
            while *face_offset < num_faces {
                let cur_offset = *face_offset;
                *face_offset += 1;

                let Some(face_index_pos) = first_face.checked_add(cur_offset) else {
                    continue;
                };
                let Some(&face_ref) = data.face_index.get(face_index_pos) else {
                    continue;
                };
                let Ok(face_idx) = usize::try_from(face_ref.unsigned_abs()) else {
                    continue;
                };
                let Some(face) = data.faces.get(face_idx) else {
                    continue;
                };

                let other_area_i32 = if face.front_area == current_area_i32 {
                    face.back_area
                } else {
                    face.front_area
                };
                if other_area_i32 <= 0 {
                    continue;
                }
                let Ok(other_idx) = usize::try_from(other_area_i32) else {
                    continue;
                };

                if let Some(other_slot) = self.midrange_areas.get_mut(other_idx)
                    && other_slot.valid
                {
                    other_slot.valid = false;
                    descended = Some(other_idx);
                    break;
                }
            }

            if let Some(next_idx) = descended {
                self.cluster_areas.push(next_idx);
                self.flood_stack.push((next_idx, 0));
            } else {
                self.flood_stack.pop();
            }
        }
    }
}

const fn matches_goal_type(goal_type: i32, contents: i32) -> bool {
    if (goal_type & ALTROUTEGOAL_ALL) != 0 {
        return true;
    }
    if (goal_type & ALTROUTEGOAL_CLUSTERPORTALS) != 0
        && (contents & AREACONTENTS_CLUSTERPORTAL) != 0
    {
        return true;
    }
    (goal_type & ALTROUTEGOAL_VIEWPORTALS) != 0 && (contents & AREACONTENTS_VIEWPORTAL) != 0
}

fn i32_to_u16_wrapping(value: i32) -> u16 {
    u16::try_from(value.cast_unsigned() & 0xffff).unwrap_or(0)
}

/// Convert `i32` to `f32` matching C `(float)value` with single IEEE-754 rounding.
fn i32_to_f32(value: i32) -> f32 {
    let mag = value.unsigned_abs();
    let hi = u16::try_from(mag >> 16).unwrap_or(0);
    let lo = u16::try_from(mag & 0xffff).unwrap_or(0);
    let abs_f32 = f32::from(hi) * 65536.0_f32 + f32::from(lo);
    if value < 0 { -abs_f32 } else { abs_f32 }
}

/// Round `f64` to `f32` using IEEE-754 round-to-nearest-even without `as` casts.
fn f64_to_f32(value: f64) -> f32 {
    let bits = value.to_bits();
    let sign_bit = if (bits >> 63) != 0 {
        0x8000_0000_u32
    } else {
        0_u32
    };
    let exp64 = u32::try_from((bits >> 52) & 0x7ff).unwrap_or(0);
    let frac64 = bits & 0x000f_ffff_ffff_ffff_u64;

    if exp64 == 0x7ff {
        if frac64 == 0 {
            return f32::from_bits(sign_bit | 0x7f80_0000);
        }
        let payload = u32::try_from(frac64 >> 29).unwrap_or(0);
        return f32::from_bits(sign_bit | 0x7fc0_0000 | payload);
    }

    if exp64 == 0 {
        return f32::from_bits(sign_bit);
    }

    if exp64 >= 896 + 255 {
        return f32::from_bits(sign_bit | 0x7f80_0000);
    }

    if exp64 > 896 {
        let exp32 = exp64 - 896;
        let frac32 = u32::try_from(frac64 >> 29).unwrap_or(0);
        let rem = frac64 & ((1_u64 << 29) - 1);
        let half = 1_u64 << 28;
        let round_up = rem > half || (rem == half && (frac32 & 1) != 0);
        let raw = (exp32 << 23) | frac32;
        let rounded = raw.wrapping_add(u32::from(round_up));
        return f32::from_bits(sign_bit | rounded);
    }

    let shift = 30 + (896 - exp64);
    if shift >= 55 {
        return f32::from_bits(sign_bit);
    }
    let sig53 = (1_u64 << 52) | frac64;
    let frac32 = u32::try_from(sig53 >> shift).unwrap_or(0);
    let half = 1_u64 << (shift - 1);
    let mask = (1_u64 << shift) - 1;
    let rem = sig53 & mask;
    let round_up = rem > half || (rem == half && (frac32 & 1) != 0);
    let rounded = frac32.wrapping_add(u32::from(round_up));
    f32::from_bits(sign_bit | rounded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_type_filter_matches_c_semantics() {
        let cases = [
            (0, 0, false),
            (
                0,
                AREACONTENTS_CLUSTERPORTAL | AREACONTENTS_VIEWPORTAL,
                false,
            ),
            (ALTROUTEGOAL_ALL, 0, true),
            (ALTROUTEGOAL_CLUSTERPORTALS, 0, false),
            (
                ALTROUTEGOAL_CLUSTERPORTALS,
                AREACONTENTS_CLUSTERPORTAL,
                true,
            ),
            (ALTROUTEGOAL_CLUSTERPORTALS, AREACONTENTS_VIEWPORTAL, false),
            (ALTROUTEGOAL_VIEWPORTALS, AREACONTENTS_VIEWPORTAL, true),
            (
                ALTROUTEGOAL_CLUSTERPORTALS | ALTROUTEGOAL_VIEWPORTALS,
                AREACONTENTS_CLUSTERPORTAL,
                true,
            ),
            (
                ALTROUTEGOAL_CLUSTERPORTALS | ALTROUTEGOAL_VIEWPORTALS,
                AREACONTENTS_VIEWPORTAL,
                true,
            ),
            (
                ALTROUTEGOAL_CLUSTERPORTALS | ALTROUTEGOAL_VIEWPORTALS,
                0,
                false,
            ),
        ];
        for (goal_type, contents, expected) in cases {
            assert_eq!(
                matches_goal_type(goal_type, contents),
                expected,
                "goal_type={goal_type} contents={contents}"
            );
        }
    }

    #[test]
    fn i32_to_f32_matches_exact_ieee754_bits() {
        let cases = [
            (0_i32, 0.0_f32.to_bits()),
            (1, 1.0_f32.to_bits()),
            (-1, (-1.0_f32).to_bits()),
            (16_777_216, 16_777_216.0_f32.to_bits()),
            (16_777_217, 0x4b80_0000_u32),
            (16_777_218, 0x4b80_0001_u32),
            (16_777_219, 0x4b80_0002_u32),
            (i32::MAX, 0x4f00_0000_u32),
            (i32::MIN, 0xcf00_0000_u32),
        ];
        for (input, expected_bits) in cases {
            assert_eq!(i32_to_f32(input).to_bits(), expected_bits, "input={input}");
        }
    }

    #[test]
    fn f64_to_f32_matches_ieee754_rounding_and_specials() {
        let cases = [
            (0.0_f64, 0x0000_0000_u32),
            (-0.0_f64, 0x8000_0000_u32),
            (1.0_f64 / 3.0_f64, (1.0_f32 / 3.0_f32).to_bits()),
            (-100.0_f64 / 3.0_f64, (-100.0_f32 / 3.0_f32).to_bits()),
            (f64::INFINITY, f32::INFINITY.to_bits()),
            (f64::NEG_INFINITY, f32::NEG_INFINITY.to_bits()),
            (1e300_f64, f32::INFINITY.to_bits()),
            (-1e300_f64, f32::NEG_INFINITY.to_bits()),
            (1e-50_f64, 0x0000_0000_u32),
            (-1e-50_f64, 0x8000_0000_u32),
            (f64::from(f32::MIN_POSITIVE), f32::MIN_POSITIVE.to_bits()),
            (f64::from(f32::MAX), f32::MAX.to_bits()),
            // Subnormal tie-to-even at 0.5 * 2^-149 -> 0, slightly above -> 2^-149.
            (f64::from_bits(0x3690_0000_0000_0000), 0x0000_0000_u32),
            (f64::from_bits(0x3690_0000_0000_0001), 0x0000_0001_u32),
            // Largest subnormal rounding up to smallest normal.
            (f64::from_bits(0x380f_ffff_ffff_ffff), 0x0080_0000_u32),
            // Normal rounding up across exponent boundary (1.0 + (2^-24) -> even stays 1.0,
            // 1.0 + 3 * 2^-24 -> rounds to 1.0 + 2^-22).
            (f64::from_bits(0x3ff0_0000_1000_0000), 0x3f80_0000_u32),
            (f64::from_bits(0x3ff0_0000_3000_0000), 0x3f80_0002_u32),
        ];
        for (input, expected_bits) in cases {
            assert_eq!(
                f64_to_f32(input).to_bits(),
                expected_bits,
                "input={input:?} (bits={:#018x})",
                input.to_bits()
            );
        }
        assert!(f64_to_f32(f64::NAN).is_nan(), "NaN must remain NaN");
    }

    #[test]
    fn i32_to_u16_wrapping_matches_c_unsigned_short_truncation() {
        let cases = [
            (0_i32, 0_u16),
            (42, 42),
            (65535, 65535),
            (65536, 0),
            (65540, 4),
            (-1, 65535),
            (-5, 65531),
        ];
        for (input, expected) in cases {
            assert_eq!(i32_to_u16_wrapping(input), expected, "input={input}");
        }
    }
}
