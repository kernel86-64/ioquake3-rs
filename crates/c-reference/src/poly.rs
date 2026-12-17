//! Safe wrappers around C `cm_polylib.c` winding functions.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "test-only C reference FFI wrappers; pointers come from valid Rust buffers"
)]

unsafe extern "C" {
    fn ref_poly_base(normal: *const f32, dist: f32, out: *mut f32, cap: i32) -> i32;
    fn ref_poly_remove_colinear(pts: *const f32, numpoints: i32, out: *mut f32, cap: i32) -> i32;
    fn ref_poly_hull_add(
        hpts: *const f32,
        hn: i32,
        wpts: *const f32,
        wn: i32,
        normal: *const f32,
        out: *mut f32,
        cap: i32,
    ) -> i32;
    fn ref_poly_side(pts: *const f32, numpoints: i32, normal: *const f32, dist: f32) -> i32;
    fn ref_poly_measure(
        pts: *const f32,
        numpoints: i32,
        normal: *mut f32,
        dist: *mut f32,
        mins: *mut f32,
        maxs: *mut f32,
        center: *mut f32,
        area: *mut f32,
    );
    fn ref_poly_reverse(pts: *const f32, numpoints: i32, out: *mut f32, cap: i32) -> i32;
    fn ref_poly_chop(
        pts: *const f32,
        numpoints: i32,
        normal: *const f32,
        dist: f32,
        epsilon: f32,
        out: *mut f32,
        cap: i32,
    ) -> i32;
    fn ref_poly_clip(
        pts: *const f32,
        numpoints: i32,
        normal: *const f32,
        dist: f32,
        epsilon: f32,
        front: *mut f32,
        fcap: i32,
        back: *mut f32,
        bcap: i32,
        fnum: *mut i32,
        bnum: *mut i32,
    ) -> i32;
}

fn collect(buf: &[f32], count: i32) -> Vec<[f32; 3]> {
    let n = usize::try_from(count).unwrap_or(0);
    (0..n)
        .map(|i| [buf[i * 3], buf[i * 3 + 1], buf[i * 3 + 2]])
        .collect()
}

#[must_use]
pub fn base(normal: &[f32; 3], dist: f32) -> Vec<[f32; 3]> {
    let mut out = [0.0_f32; 300];
    let n = unsafe { ref_poly_base(normal.as_ptr(), dist, out.as_mut_ptr(), 100) };
    collect(&out, n)
}

type ClipPair = (Option<Vec<[f32; 3]>>, Option<Vec<[f32; 3]>>);

#[must_use]
pub fn clip(pts: &[[f32; 3]], normal: &[f32; 3], dist: f32, epsilon: f32) -> ClipPair {
    let mut flat = Vec::with_capacity(pts.len() * 3);
    for p in pts {
        flat.extend_from_slice(p);
    }
    let mut front = [0.0_f32; 204];
    let mut back = [0.0_f32; 204];
    let mut fnum = 0_i32;
    let mut bnum = 0_i32;
    let mask = unsafe {
        ref_poly_clip(
            flat.as_ptr(),
            i32::try_from(pts.len()).unwrap_or(0),
            normal.as_ptr(),
            dist,
            epsilon,
            front.as_mut_ptr(),
            68,
            back.as_mut_ptr(),
            68,
            &raw mut fnum,
            &raw mut bnum,
        )
    };
    let f = if mask & 1 != 0 {
        Some(collect(&front, fnum))
    } else {
        None
    };
    let b = if mask & 2 != 0 {
        Some(collect(&back, bnum))
    } else {
        None
    };
    (f, b)
}

/// Wrapper around C `ChopWindingInPlace`; returns `None` if fully clipped.
#[must_use]
pub fn chop(pts: &[[f32; 3]], normal: &[f32; 3], dist: f32, epsilon: f32) -> Option<Vec<[f32; 3]>> {
    let mut flat = Vec::with_capacity(pts.len() * 3);
    for p in pts {
        flat.extend_from_slice(p);
    }
    let mut out = [0.0_f32; 204];
    let n = unsafe {
        ref_poly_chop(
            flat.as_ptr(),
            i32::try_from(pts.len()).unwrap_or(0),
            normal.as_ptr(),
            dist,
            epsilon,
            out.as_mut_ptr(),
            68,
        )
    };
    if n < 0 { None } else { Some(collect(&out, n)) }
}

/// Wrapper around C `WindingArea`/`WindingBounds`/`WindingCenter`/`WindingPlane`.
#[must_use]
pub fn measure(pts: &[[f32; 3]]) -> ([f32; 3], f32, [f32; 3], [f32; 3], [f32; 3], f32) {
    let mut flat = Vec::with_capacity(pts.len() * 3);
    for p in pts {
        flat.extend_from_slice(p);
    }
    let mut normal = [0.0_f32; 3];
    let mut dist = 0.0_f32;
    let mut mins = [0.0_f32; 3];
    let mut maxs = [0.0_f32; 3];
    let mut center = [0.0_f32; 3];
    let mut area = 0.0_f32;
    unsafe {
        ref_poly_measure(
            flat.as_ptr(),
            i32::try_from(pts.len()).unwrap_or(0),
            normal.as_mut_ptr(),
            &raw mut dist,
            mins.as_mut_ptr(),
            maxs.as_mut_ptr(),
            center.as_mut_ptr(),
            &raw mut area,
        );
    }
    (normal, dist, mins, maxs, center, area)
}

/// Wrapper around C `ReverseWinding`.
#[must_use]
pub fn reverse(pts: &[[f32; 3]]) -> Vec<[f32; 3]> {
    let mut flat = Vec::with_capacity(pts.len() * 3);
    for p in pts {
        flat.extend_from_slice(p);
    }
    let mut out = [0.0_f32; 204];
    let n = unsafe {
        ref_poly_reverse(
            flat.as_ptr(),
            i32::try_from(pts.len()).unwrap_or(0),
            out.as_mut_ptr(),
            68,
        )
    };
    collect(&out, n)
}

/// Wrapper around C `WindingOnPlaneSide`.
#[must_use]
pub fn side(pts: &[[f32; 3]], normal: &[f32; 3], dist: f32) -> i32 {
    let mut flat = Vec::with_capacity(pts.len() * 3);
    for p in pts {
        flat.extend_from_slice(p);
    }
    unsafe {
        ref_poly_side(
            flat.as_ptr(),
            i32::try_from(pts.len()).unwrap_or(0),
            normal.as_ptr(),
            dist,
        )
    }
}

/// Wrapper around C `AddWindingToConvexHull` starting from an optional hull.
#[must_use]
pub fn hull_add(hull: Option<&[[f32; 3]]>, w: &[[f32; 3]], normal: &[f32; 3]) -> Vec<[f32; 3]> {
    let mut hflat = Vec::new();
    if let Some(h) = hull {
        for p in h {
            hflat.extend_from_slice(p);
        }
    }
    let mut wflat = Vec::with_capacity(w.len() * 3);
    for p in w {
        wflat.extend_from_slice(p);
    }
    let mut out = [0.0_f32; 384];
    let n = unsafe {
        ref_poly_hull_add(
            hflat.as_ptr(),
            i32::try_from(hull.map_or(0, <[[f32; 3]]>::len)).unwrap_or(0),
            wflat.as_ptr(),
            i32::try_from(w.len()).unwrap_or(0),
            normal.as_ptr(),
            out.as_mut_ptr(),
            128,
        )
    };
    collect(&out, n)
}

/// Wrapper around C `RemoveColinearPoints`.
#[must_use]
pub fn remove_colinear(pts: &[[f32; 3]]) -> Vec<[f32; 3]> {
    let mut flat = Vec::with_capacity(pts.len() * 3);
    for p in pts {
        flat.extend_from_slice(p);
    }
    let mut out = [0.0_f32; 204];
    let n = unsafe {
        ref_poly_remove_colinear(
            flat.as_ptr(),
            i32::try_from(pts.len()).unwrap_or(0),
            out.as_mut_ptr(),
            68,
        )
    };
    collect(&out, n)
}
