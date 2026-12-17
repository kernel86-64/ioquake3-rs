//! Differential tests: Rust `q_math` port vs unmodified C `q_math.c`.

use ioq3_c_reference::q_math as c;
use ioq3_qcommon::q_math as r;
use ioq3_qcommon::q_math::{CPlane, Vec3, Vec4};

struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        u32::try_from(x >> 32).unwrap_or(0)
    }

    fn unit(&mut self) -> f32 {
        let v = u16::try_from(self.next() & 0xffff).unwrap_or(0);
        f32::from(v) / 65536.0_f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }

    fn vec3(&mut self, scale: f32) -> Vec3 {
        [
            self.range(-scale, scale),
            self.range(-scale, scale),
            self.range(-scale, scale),
        ]
    }

    fn unit_vec3(&mut self) -> Vec3 {
        for _ in 0..20 {
            let v = self.vec3(2.0);
            if r::dot_product(&v, &v) > 0.01 {
                let mut n = v;
                let _ = r::vector_normalize(&mut n);
                return n;
            }
        }
        [1.0, 0.0, 0.0]
    }
}

struct Report {
    cases: usize,
    diffs: usize,
}

impl Report {
    const fn new() -> Self {
        Self { cases: 0, diffs: 0 }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "diagnostic helper accepts both Copy and owned values for comparison"
    )]
    fn check<T: PartialEq + core::fmt::Debug>(&mut self, what: &str, rust: T, reference: T) {
        self.cases += 1;
        if rust != reference {
            self.diffs += 1;
            if self.diffs <= 30 {
                eprintln!("DIFF {what}: rust={rust:?} c={reference:?}");
            }
        }
    }

    fn f32(&mut self, what: &str, rust: f32, reference: f32) {
        self.cases += 1;
        if rust.to_bits() != reference.to_bits() {
            self.diffs += 1;
            if self.diffs <= 30 {
                eprintln!(
                    "DIFF {what}: rust={rust:?} ({:#010x}) c={reference:?} ({:#010x})",
                    rust.to_bits(),
                    reference.to_bits()
                );
            }
        }
    }

    fn v3(&mut self, what: &str, rust: Vec3, reference: Vec3) {
        self.f32(&format!("{what}.x"), rust[0], reference[0]);
        self.f32(&format!("{what}.y"), rust[1], reference[1]);
        self.f32(&format!("{what}.z"), rust[2], reference[2]);
    }

    fn v4(&mut self, what: &str, rust: Vec4, reference: Vec4) {
        for i in 0..4 {
            self.f32(&format!("{what}[{i}]"), rust[i], reference[i]);
        }
    }

    fn m3(&mut self, what: &str, rust: [[f32; 3]; 3], reference: [[f32; 3]; 3]) {
        for i in 0..3 {
            for j in 0..3 {
                self.f32(&format!("{what}[{i}][{j}]"), rust[i][j], reference[i][j]);
            }
        }
    }

    fn finish(self, name: &str) {
        println!(
            "{name}: {} comparisons, {} differences",
            self.cases, self.diffs
        );
        assert_eq!(
            self.diffs, 0,
            "{name}: differences={} cases={}",
            self.diffs, self.cases
        );
    }
}

#[test]
fn q_math_rng_and_scalars_match_c() {
    let mut report = Report::new();
    for seed in [0_i32, 1, -1, 0x7fff_ffff, i32::MIN, 12345, -987_654] {
        let mut rs = seed;
        let mut cs = seed;
        for step in 0..16 {
            let rv = r::q_rand(&mut rs);
            let cv = c::q_rand(&mut cs);
            report.check(&format!("q_rand seed{seed} step{step}"), rv, cv);
            report.check(&format!("q_rand seed state{seed} {step}"), rs, cs);
        }
    }
    for seed in [0_i32, 1, -1, 12345, 0x1234_5678] {
        let mut rs = seed;
        let mut cs = seed;
        for step in 0..16 {
            report.f32(
                &format!("q_random seed{seed} step{step}"),
                r::q_random(&mut rs),
                c::q_random(&mut cs),
            );
            report.check(&format!("q_random state {seed} {step}"), rs, cs);
        }
        rs = seed;
        cs = seed;
        for step in 0..16 {
            report.f32(
                &format!("q_crandom seed{seed} step{step}"),
                r::q_crandom(&mut rs),
                c::q_crandom(&mut cs),
            );
            report.check(&format!("q_crandom state {seed} {step}"), rs, cs);
        }
    }

    for i in [
        i32::MIN,
        -100_000,
        -32769,
        -32768,
        -32767,
        -129,
        -128,
        -127,
        -1,
        0,
        1,
        126,
        127,
        128,
        255,
        32767,
        32768,
        65535,
        100_000,
        i32::MAX,
    ] {
        report.check(
            &format!("clamp_char({i})"),
            i32::from(r::clamp_char(i)),
            c::clamp_char(i),
        );
        report.check(
            &format!("clamp_short({i})"),
            i32::from(r::clamp_short(i)),
            c::clamp_short(i),
        );
    }

    for x in [
        0.0_f32,
        -0.0,
        1.0,
        -1.0,
        4.0,
        0.5,
        12345.678,
        1e-30,
        1e30,
        f32::MIN_POSITIVE,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
        -f32::NAN,
    ] {
        report.f32(&format!("q_fabs({x:?})"), r::q_fabs(x), c::q_fabs(x));
        report.f32(&format!("q_rsqrt({x:?})"), r::q_rsqrt(x), c::q_rsqrt(x));
        report.check(&format!("q_isnan({x:?})"), r::q_isnan(x), c::q_isnan(x));
    }

    let mut rng = Rng::new(0x1111_2222_3333_4444);
    for i in 0..200 {
        let x = f32::from_bits(rng.next() & 0x7f7f_ffff);
        report.f32(&format!("q_rsqrt rand{i}"), r::q_rsqrt(x), c::q_rsqrt(x));
        report.f32(&format!("q_fabs rand{i}"), r::q_fabs(-x), c::q_fabs(-x));
    }
    for i in 0..200 {
        let x = f32::from_bits(rng.next());
        report.check(&format!("q_isnan bits{i}"), r::q_isnan(x), c::q_isnan(x));
    }
    report.finish("q_math rng/scalars");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single differential scenario covering q_math angle functions"
)]
fn q_math_angles_match_c() {
    let mut report = Report::new();
    let mut rng = Rng::new(0x2222_3333_4444_5555);

    for &b in &[-2_i32, -1, 0, 1, 2, 80, 161, 162, 163, 1000] {
        report.v3(
            &format!("byte_to_dir({b})"),
            r::byte_to_dir(b),
            c::byte_to_dir(b),
        );
    }
    report.check(
        "dir_to_byte(None)",
        r::dir_to_byte(None),
        c::dir_to_byte(None),
    );
    for i in 0..300 {
        let v = rng.vec3(2.0);
        report.check(
            &format!("dir_to_byte rand{i}"),
            r::dir_to_byte(Some(&v)),
            c::dir_to_byte(Some(&v)),
        );
    }
    let zero = [0.0_f32; 3];
    report.check(
        "dir_to_byte zero",
        r::dir_to_byte(Some(&zero)),
        c::dir_to_byte(Some(&zero)),
    );

    for (from, to, frac) in [
        (0.0, 10.0, 0.5),
        (350.0, 10.0, 0.5),
        (10.0, 350.0, 0.25),
        (-170.0, 170.0, 0.5),
        (170.0, -170.0, 1.5),
        (0.0, 180.0, 0.5),
        (0.0, -180.0, 0.5),
    ] {
        report.f32(
            &format!("lerp_angle({from},{to},{frac})"),
            r::lerp_angle(from, to, frac),
            c::lerp_angle(from, to, frac),
        );
    }
    for i in 0..300 {
        let from = rng.range(-1000.0, 1000.0);
        let to = rng.range(-1000.0, 1000.0);
        let frac = rng.range(-1.0, 2.0);
        report.f32(
            &format!("lerp_angle rand{i}"),
            r::lerp_angle(from, to, frac),
            c::lerp_angle(from, to, frac),
        );
        report.f32(
            &format!("angle_subtract rand{i}"),
            r::angle_subtract(from, to),
            c::angle_subtract(from, to),
        );
        report.f32(
            &format!("angle_mod rand{i} a{from}"),
            r::angle_mod(from),
            c::angle_mod(from),
        );
        report.f32(
            &format!("angle_normalize_360 rand{i} a{from}"),
            r::angle_normalize_360(from),
            c::angle_normalize_360(from),
        );
        report.f32(
            &format!("angle_normalize_180 rand{i} a{from}"),
            r::angle_normalize_180(from),
            c::angle_normalize_180(from),
        );
        report.f32(
            &format!("angle_delta rand{i}"),
            r::angle_delta(from, to),
            c::angle_delta(from, to),
        );
        let v1 = rng.vec3(720.0);
        let v2 = rng.vec3(720.0);
        report.v3(
            &format!("angles_subtract rand{i}"),
            r::angles_subtract(&v1, &v2),
            c::angles_subtract(&v1, &v2),
        );
    }
    for a in [
        0.0, 180.0, -180.0, 360.0, -360.0, 720.0, 179.9999, -179.9999, 1e-6, -1e-6,
    ] {
        report.f32(
            &format!("angle_mod edge {a}"),
            r::angle_mod(a),
            c::angle_mod(a),
        );
        report.f32(
            &format!("angle_normalize_360 edge {a}"),
            r::angle_normalize_360(a),
            c::angle_normalize_360(a),
        );
        report.f32(
            &format!("angle_normalize_180 edge {a}"),
            r::angle_normalize_180(a),
            c::angle_normalize_180(a),
        );
    }

    for i in 0..200 {
        let angles = [
            rng.range(-720.0, 720.0),
            rng.range(-720.0, 720.0),
            rng.range(-720.0, 720.0),
        ];
        report.v3(
            &format!("vectoangles rand{i}"),
            r::vectoangles(&angles),
            c::vectoangles(&angles),
        );
        let (rf, rr, ru) = r::angle_vectors(&angles);
        let (cf, cr, cu) = c::angle_vectors(&angles);
        report.v3(&format!("angle_vectors f rand{i}"), rf, cf);
        report.v3(&format!("angle_vectors r rand{i}"), rr, cr);
        report.v3(&format!("angle_vectors u rand{i}"), ru, cu);
        report.m3(
            &format!("angles_to_axis rand{i}"),
            r::angles_to_axis(&angles),
            c::angles_to_axis(&angles),
        );
    }
    for v in [
        [0.0_f32, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [1.0, 1.0, 1.0],
    ] {
        report.v3(
            &format!("vectoangles edge {v:?}"),
            r::vectoangles(&v),
            c::vectoangles(&v),
        );
    }

    report.finish("q_math angles");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single differential scenario covering q_math vector/geometry functions"
)]
fn q_math_vectors_and_geometry_match_c() {
    let mut report = Report::new();
    let mut rng = Rng::new(0x3333_4444_5555_6666);

    report.check("axis_clear", r::axis_clear(), c::axis_clear());
    let axis = [rng.unit_vec3(), rng.vec3(1.0), rng.vec3(1.0)];
    report.m3("axis_copy", r::axis_copy(&axis), c::axis_copy(&axis));

    for i in 0..200 {
        let a = rng.vec3(5.0);
        let b = rng.vec3(5.0);
        report.f32(
            &format!("dot rand{i}"),
            r::dot_product(&a, &b),
            c::dot_product(&a, &b),
        );
        report.v3(
            &format!("cross rand{i}"),
            r::cross_product(&a, &b),
            c::cross_product(&a, &b),
        );
        report.v3(
            &format!("sub rand{i}"),
            r::vector_subtract(&a, &b),
            c::vector_subtract(&a, &b),
        );
        report.v3(
            &format!("add rand{i}"),
            r::vector_add(&a, &b),
            c::vector_add(&a, &b),
        );
        report.v3(
            &format!("scale rand{i}"),
            r::vector_scale(&a, 2.5),
            c::vector_scale(&a, 2.5),
        );
        report.v3(
            &format!("copy rand{i}"),
            r::macro_vector_copy(&a),
            c::vector_copy(&a),
        );
        report.check(
            &format!("dot fn rand{i}"),
            r::macro_dot_product(&a, &b),
            c::dot_product(&a, &b),
        );
        report.v3(
            &format!("ma rand{i}"),
            r::vector_ma(&a, 0.75, &b),
            c::vector_ma(&a, 0.75, &b),
        );
        report.v3(
            &format!("macro sub rand{i}"),
            r::macro_vector_subtract(&a, &b),
            c::vector_subtract(&a, &b),
        );
        report.v3(
            &format!("macro add rand{i}"),
            r::macro_vector_add(&a, &b),
            c::vector_add(&a, &b),
        );
        report.v3(
            &format!("macro scale rand{i}"),
            r::macro_vector_scale(&a, -1.5),
            c::vector_scale(&a, -1.5),
        );
        report.v3(
            &format!("macro ma rand{i}"),
            r::macro_vector_ma(&a, 1.25, &b),
            c::vector_ma(&a, 1.25, &b),
        );
        let mut ra = a;
        let mut ca = a;
        report.f32(
            &format!("normalize len rand{i}"),
            r::vector_normalize(&mut ra),
            c::vector_normalize(&mut ca),
        );
        report.v3(&format!("normalize vec rand{i}"), ra, ca);
        let (rl, rv) = r::vector_normalize2(&a);
        let (cl, cv) = c::vector_normalize2(&a);
        report.f32(&format!("normalize2 len rand{i}"), rl, cl);
        report.v3(&format!("normalize2 vec rand{i}"), rv, cv);
        report.f32(
            &format!("length rand{i}"),
            r::vector_length(&a),
            c::vector_length(&a),
        );
        report.f32(
            &format!("length_sq rand{i}"),
            r::vector_length_squared(&a),
            c::vector_length_squared(&a),
        );
        let v4 = [a[0], a[1], a[2], b[0]];
        report.v4(
            &format!("vector4_scale rand{i}"),
            r::vector4_scale(&v4, -0.5),
            c::vector4_scale(&v4, -0.5),
        );
        let v = rng.unit_vec3();
        report.v3(
            &format!("perp rand{i}"),
            r::perpendicular_vector(&v),
            c::perpendicular_vector(&v),
        );
        let (rr, ru) = r::make_normal_vectors(&v);
        let (cr, cu) = c::make_normal_vectors(&v);
        report.v3(&format!("make_normal right rand{i}"), rr, cr);
        report.v3(&format!("make_normal up rand{i}"), ru, cu);
    }

    // Plane tests.
    for i in 0..150 {
        let a = rng.vec3(4.0);
        let b = rng.vec3(4.0);
        let c3 = rng.vec3(4.0);
        let ro = r::plane_from_points(&a, &b, &c3);
        let (co, cp) = c::plane_from_points(&a, &b, &c3);
        report.check(&format!("plane_from_points ok {i}"), ro.is_some(), co);
        if let Some(rp) = ro
            && co
        {
            report.v4(&format!("plane_from_points plane {i}"), rp, cp);
        }
    }
    for i in 0..100 {
        let a = rng.vec3(2.0);
        let b = rng.vec3(2.0);
        let c3 = [
            a[0] + (b[0] - a[0]) * 0.5,
            a[1] + (b[1] - a[1]) * 0.5,
            a[2] + (b[2] - a[2]) * 0.5,
        ];
        let ro = r::plane_from_points(&a, &b, &c3);
        let (co, _cp) = c::plane_from_points(&a, &b, &c3);
        report.check(
            &format!("plane_from_points collinear {i}"),
            ro.is_some(),
            co,
        );
    }
    for i in 0..150 {
        let dir = rng.unit_vec3();
        let point = rng.vec3(3.0);
        let degrees = [0.0, 90.0, 180.0, -45.0, 360.0, 123.4][i % 6];
        report.v3(
            &format!("rotate_point rand{i}"),
            r::rotate_point_around_vector(&dir, &point, degrees),
            c::rotate_point_around_vector(&dir, &point, degrees),
        );
        let mut raxis = [dir, [0.0; 3], [0.0; 3]];
        let caxis_in = [dir, [0.0; 3], [0.0; 3]];
        r::rotate_around_direction(&mut raxis, degrees);
        let caxis = c::rotate_around_direction(&caxis_in, degrees);
        report.m3(&format!("rotate_around_dir rand{i}"), raxis, caxis);
    }
    // Axis vectors and known angles.
    for angles in [
        [0.0_f32, 0.0, 0.0],
        [90.0, 0.0, 0.0],
        [0.0, 90.0, 0.0],
        [0.0, 0.0, 90.0],
        [30.0, 45.0, 60.0],
        [-45.0, 180.0, -30.0],
    ] {
        report.m3(
            &format!("angles_to_axis {angles:?}"),
            r::angles_to_axis(&angles),
            c::angles_to_axis(&angles),
        );
    }

    // Projection.
    for i in 0..200 {
        let p = rng.vec3(5.0);
        let normal = rng.unit_vec3();
        report.v3(
            &format!("project_point rand{i}"),
            r::project_point_on_plane(&p, &normal),
            c::project_point_on_plane(&p, &normal),
        );
    }
    for i in 0..200 {
        let input = rng.vec3(5.0);
        let matrix = [rng.vec3(1.0), rng.vec3(1.0), rng.vec3(1.0)];
        report.v3(
            &format!("vector_rotate rand{i}"),
            r::vector_rotate(&input, &matrix),
            c::vector_rotate(&input, &matrix),
        );
        let m2 = [rng.vec3(1.0), rng.vec3(1.0), rng.vec3(1.0)];
        report.m3(
            &format!("matrix_multiply rand{i}"),
            r::matrix_multiply(&matrix, &m2),
            c::matrix_multiply(&matrix, &m2),
        );
    }

    // Bounds and planes.
    for i in 0..150 {
        let mins = rng.vec3(5.0);
        let maxs = rng.vec3(5.0);
        report.f32(
            &format!("radius_from_bounds rand{i}"),
            r::radius_from_bounds(&mins, &maxs),
            c::radius_from_bounds(&mins, &maxs),
        );
        let (rmins, rmaxs) = r::clear_bounds();
        let (cmins, cmaxs) = c::clear_bounds();
        report.v3(&format!("clear_bounds mins {i}"), rmins, cmins);
        report.v3(&format!("clear_bounds maxs {i}"), rmaxs, cmaxs);
        let mut rm = mins;
        let mut rx = maxs;
        let mut cm = mins;
        let mut cx = maxs;
        let p = rng.vec3(10.0);
        r::add_point_to_bounds(&p, &mut rm, &mut rx);
        c::add_point_to_bounds(&p, &mut cm, &mut cx);
        report.v3(&format!("add_point mins {i}"), rm, cm);
        report.v3(&format!("add_point maxs {i}"), rx, cx);

        let mins2 = rng.vec3(5.0);
        let maxs2 = rng.vec3(5.0);
        report.check(
            &format!("bounds_intersect rand{i}"),
            r::bounds_intersect(&mins, &maxs, &mins2, &maxs2),
            c::bounds_intersect(&mins, &maxs, &mins2, &maxs2),
        );
        let origin = rng.vec3(5.0);
        let radius = rng.range(0.0, 5.0);
        report.check(
            &format!("bounds_intersect_sphere rand{i}"),
            r::bounds_intersect_sphere(&mins, &maxs, &origin, radius),
            c::bounds_intersect_sphere(&mins, &maxs, &origin, radius),
        );
        report.check(
            &format!("bounds_intersect_point rand{i}"),
            r::bounds_intersect_point(&mins, &maxs, &origin),
            c::bounds_intersect_point(&mins, &maxs, &origin),
        );

        let normal = rng.unit_vec3();
        let dist = rng.range(-10.0, 10.0);
        let plane_type = i32::try_from(rng.next() % 4).unwrap_or(0);
        let signbits = i32::try_from(rng.next() % 16).unwrap_or(0);
        let plane_u8 = u8::try_from(plane_type).unwrap_or(0);
        let signbits_u8 = u8::try_from(signbits).unwrap_or(0);
        let query = CPlane {
            normal,
            dist,
            plane_type: plane_u8,
            signbits: signbits_u8,
            pad: [0; 2],
        };
        report.check(
            &format!("box_on_plane_side rand{i}"),
            r::box_on_plane_side(&mins, &maxs, &query),
            c::box_on_plane_side(&mins, &maxs, &normal, dist, plane_type, signbits),
        );
        let mut rp = CPlane {
            normal,
            dist,
            plane_type: plane_u8,
            signbits: 0,
            pad: [0; 2],
        };
        r::set_plane_signbits(&mut rp);
        report.check(
            &format!("set_plane_signbits rand{i}"),
            i32::from(rp.signbits),
            c::set_plane_signbits(&normal),
        );
    }

    report.finish("q_math vectors/geometry");
}

#[test]
fn q_math_misc_match_c() {
    let mut report = Report::new();
    let mut rng = Rng::new(0x4444_5555_6666_7777);

    for i in 0..100 {
        let r = rng.unit();
        let g = rng.unit();
        let b = rng.unit();
        let a = rng.unit();
        report.check(
            &format!("color_bytes3 {i}"),
            r::color_bytes3(r, g, b),
            c::color_bytes3(r, g, b),
        );
        report.check(
            &format!("color_bytes4 {i}"),
            r::color_bytes4(r, g, b, a),
            c::color_bytes4(r, g, b, a),
        );
        let color = rng.vec3(3.0);
        let (rmax, rcolor) = r::normalize_color(&color);
        let (ref_max, ref_color) = c::normalize_color(&color);
        report.f32(&format!("normalize_color max {i}"), rmax, ref_max);
        report.v3(&format!("normalize_color out {i}"), rcolor, ref_color);
    }
    let zero = [0.0_f32; 3];
    let (rmax, rcolor) = r::normalize_color(&zero);
    let (cmax, ccolor) = c::normalize_color(&zero);
    report.f32("normalize_color zero max", rmax, cmax);
    report.v3("normalize_color zero out", rcolor, ccolor);

    let mut seed = 0x1234_5678_i32;
    let mut cseed = seed;
    report.check(
        "q_rand initial",
        r::q_rand(&mut seed),
        c::q_rand(&mut cseed),
    );

    for val in [
        0_i32,
        1,
        2,
        3,
        4,
        7,
        8,
        255,
        256,
        1023,
        1024,
        65535,
        65536,
        1_000_000,
        i32::MAX,
    ] {
        report.check(&format!("q_log2({val})"), r::q_log2(val), c::q_log2(val));
    }

    for c in [
        -1.5_f32,
        -1.0,
        -0.75,
        -0.5,
        0.0,
        0.5,
        0.75,
        1.0,
        1.5,
        f32::NAN,
    ] {
        report.f32(&format!("q_acos({c:?})"), r::q_acos(c), c::q_acos(c));
    }
    for i in 0..200 {
        let c = rng.range(-1.0, 1.0);
        report.f32(&format!("q_acos rand{i}"), r::q_acos(c), c::q_acos(c));
        let p = rng.vec3(5.0);
        let mut rn = p;
        let mut cn = p;
        report.f32(
            &format!("vector_normalize rand{i}"),
            r::vector_normalize(&mut rn),
            c::vector_normalize(&mut cn),
        );
        report.v3(&format!("vector_normalize vec rand{i}"), rn, cn);
    }

    report.finish("q_math misc");
}
