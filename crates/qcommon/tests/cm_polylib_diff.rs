use ioq3_c_reference::poly as c;
use ioq3_qcommon::cm_polylib::{
    Winding, add_winding_to_convex_hull, base_winding_for_plane, chop_winding,
    chop_winding_in_place, clip_winding_epsilon, remove_colinear_points, reverse_winding,
    winding_area, winding_bounds, winding_center, winding_on_plane_side, winding_plane,
};
use ioq3_qcommon::q_math::Vec3;

fn vec3(a: [f32; 3]) -> Vec3 {
    a
}

#[test]
#[expect(
    clippy::too_many_lines,
    clippy::float_cmp,
    reason = "single differential test comparing exact float output against the C reference"
)]
fn cm_polylib_matches_c() {
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    let inv_sqrt3 = (1.0_f32 / 3.0).sqrt();
    let normals = [
        [0.0_f32, 0.0, 1.0],
        [0.0, 1.0, 0.0],
        [1.0, 0.0, 0.0],
        [inv_sqrt3, inv_sqrt3, inv_sqrt3],
        [0.0, 0.0, -1.0],
        [inv_sqrt2, 0.0, -inv_sqrt2],
        [0.1, 0.2, 0.974_679_4],
        [0.0, -1.0, 0.0],
    ];
    for normal in normals {
        for dist in [-1024.0_f32, -1.0, 0.0, 0.5, 32.0, 4096.0] {
            cases += 1;
            let r = base_winding_for_plane(&vec3(normal), dist);
            let cv = c::base(&normal, dist);
            let rv: Vec<[f32; 3]> = r.points;
            if rv != cv {
                diffs += 1;
                eprintln!("DIFF base {normal:?} {dist}: rust={rv:?} c={cv:?}");
            }
        }
    }
    let planes = [
        ([0.0_f32, 0.0, 1.0], 0.0_f32),
        ([0.0, 0.0, 1.0], 10.0),
        ([0.0, 0.0, 1.0], -10.0),
        ([1.0, 0.0, 0.0], 5.0),
        ([0.0, 1.0, 0.0], -3.0),
        ([inv_sqrt2, inv_sqrt2, 0.0], 4.0),
        ([0.0, 0.0, 1.0], 0.05),
    ];
    for normal in normals {
        for dist in [-2048.0_f32, 0.0, 100.0, 2048.0] {
            let w = base_winding_for_plane(&vec3(normal), dist);
            let pts: Vec<[f32; 3]> = w.points.clone();
            for (cn, cd) in planes {
                for eps in [0.0_f32, 0.1, 1.0] {
                    cases += 1;
                    let (rf, rb) = clip_winding_epsilon(&w, &vec3(cn), cd, eps);
                    let (cf, cb) = c::clip(&pts, &cn, cd, eps);
                    let rfv: Option<Vec<[f32; 3]>> = rf.map(|x| x.points);
                    let rbv: Option<Vec<[f32; 3]>> = rb.map(|x| x.points);
                    if rfv != cf || rbv != cb {
                        diffs += 1;
                        eprintln!(
                            "DIFF clip {normal:?}/{dist} by {cn:?}@{cd} eps{eps}: rust=({rfv:?},{rbv:?}) c=({cf:?},{cb:?})"
                        );
                    }
                }
            }
        }
    }
    for normal in normals {
        for dist in [-2048.0_f32, 0.0, 100.0, 2048.0] {
            let w = base_winding_for_plane(&vec3(normal), dist);
            let pts: Vec<[f32; 3]> = w.points.clone();
            for (cn, cd) in planes {
                for (pi, eps) in [0.0_f32, 0.1, 1.0].into_iter().enumerate() {
                    cases += 1;
                    let r = chop_winding_in_place(&w, &vec3(cn), cd, eps).map(|x| x.points);
                    let cv = c::chop(&pts, &cn, cd, eps);
                    if r != cv {
                        diffs += 1;
                        eprintln!("DIFF chop eps{eps}: rust={r:?} c={cv:?}");
                    }
                    if pi == 1 {
                        cases += 1;
                        let r = chop_winding(&w, &vec3(cn), cd).map(|x| x.points);
                        if r != cv {
                            diffs += 1;
                            eprintln!("DIFF chop default: rust={r:?} c={cv:?}");
                        }
                    }
                }
            }
        }
    }
    // Measure winding properties on bases, clipped halves and reversed windings.
    let mut extra: Vec<Vec<[f32; 3]>> = Vec::new();
    for normal in normals {
        for dist in [-2048.0_f32, 0.0, 100.0, 4096.0] {
            let w = base_winding_for_plane(&vec3(normal), dist);
            extra.push(w.points.clone());
            extra.push(reverse_winding(&w).points);
        }
    }
    for normal in normals {
        for dist in [-2048.0_f32, 0.0, 100.0, 2048.0] {
            let w = base_winding_for_plane(&vec3(normal), dist);
            let (rf, rb) = clip_winding_epsilon(&w, &[1.0_f32, 0.0, 0.0], 5.0, 0.1);
            if let Some(x) = rf {
                extra.push(x.points);
            }
            if let Some(x) = rb {
                extra.push(x.points);
            }
        }
    }
    for pts in &extra {
        cases += 1;
        let w = Winding::new(pts.clone());
        let (cn, cd, cmin, cmax, cctr, carea) = c::measure(pts);
        let (rn, rd) = winding_plane(&w).unwrap_or(([0.0; 3], 0.0));
        let (rmin, rmax) = winding_bounds(&w);
        let rctr = winding_center(&w).unwrap_or([0.0; 3]);
        let rarea = winding_area(&w);
        if rn != cn || rd != cd || rmin != cmin || rmax != cmax || rctr != cctr || rarea != carea {
            diffs += 1;
            eprintln!(
                "DIFF measure {pts:?}: rust=({rn:?},{rd},{rmin:?},{rmax:?},{rctr:?},{rarea}) c=({cn:?},{cd},{cmin:?},{cmax:?},{cctr:?},{carea})"
            );
        }
        for (sn, sd) in planes {
            cases += 1;
            let rs = winding_on_plane_side(&w, &sn, sd);
            let cs = c::side(pts, &sn, sd);
            if rs != cs {
                diffs += 1;
                eprintln!("DIFF side {sn:?}@{sd}: rust={rs} c={cs}");
            }
        }
        cases += 1;
        let mut rc = w.clone();
        remove_colinear_points(&mut rc);
        let cc = c::remove_colinear(pts);
        if rc.points != cc {
            diffs += 1;
            eprintln!("DIFF remove colinear: rust={:?} c={cc:?}", rc.points);
        }
        cases += 1;
        let rr = reverse_winding(&w).points;
        let cr = c::reverse(pts);
        if rr != cr {
            diffs += 1;
            eprintln!("DIFF reverse: rust={rr:?} c={cr:?}");
        }
    }
    let base = base_winding_for_plane(&[0.0, 0.0, 1.0], 0.0);
    let cuts = [
        ([1.0_f32, 0.0, 0.0], 5.0_f32),
        ([0.0, 1.0, 0.0], 5.0),
        ([1.0, 1.0, 0.0], 4.0),
        ([-1.0, 0.0, 0.0], -1000.0),
        ([0.0, -1.0, 0.0], -500.0),
    ];
    let mut parts = vec![base.clone()];
    for (cn, cd) in cuts {
        if let Some(part) = chop_winding_in_place(&base, &cn, cd, 0.1) {
            parts.push(part);
        }
    }
    let mut rh: Option<Winding> = None;
    let mut ch: Option<Vec<[f32; 3]>> = None;
    for w in &parts {
        cases += 1;
        add_winding_to_convex_hull(&mut rh, w, &[0.0, 0.0, 1.0]);
        ch = Some(c::hull_add(ch.as_deref(), &w.points, &[0.0, 0.0, 1.0]));
        let rv = rh.as_ref().map(|x| &x.points);
        if rv != ch.as_ref() {
            diffs += 1;
            eprintln!("DIFF hull add: rust={rv:?} c={ch:?}");
        }
    }
    let collinear = [
        [0.0_f32, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [20.0, 0.0, 0.0],
        [20.0, 20.0, 0.0],
        [0.0, 20.0, 0.0],
        [0.0, 10.0, 0.0],
    ];
    cases += 1;
    let mut rw = Winding::new(collinear.to_vec());
    remove_colinear_points(&mut rw);
    let cw = c::remove_colinear(&collinear);
    if rw.points != cw {
        diffs += 1;
        eprintln!("DIFF collinear square: rust={:?} c={cw:?}", rw.points);
    }
    println!("cm_polylib: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
