#include "q_math.c"

int ref_q_rand(int *seed) { return Q_rand(seed); }
float ref_q_random(int *seed) { return Q_random(seed); }
float ref_q_crandom(int *seed) { return Q_crandom(seed); }
int ref_clamp_char(int i) { return ClampChar(i); }
int ref_clamp_short(int i) { return ClampShort(i); }

int ref_dir_to_byte(const float *dir) {
    vec3_t d;
    if (dir == NULL) {
        return DirToByte(NULL);
    }
    memcpy(d, dir, sizeof(d));
    return DirToByte(d);
}

void ref_byte_to_dir(int b, float *out) {
    vec3_t d;
    ByteToDir(b, d);
    memcpy(out, d, sizeof(d));
}

unsigned ref_color_bytes3(float r, float g, float b) {
    return ColorBytes3(r, g, b) & 0x00ffffffu;
}

unsigned ref_color_bytes4(float r, float g, float b, float a) {
    return ColorBytes4(r, g, b, a);
}

float ref_normalize_color(const float *in, float *out) {
    vec3_t i, o;
    float r;
    memcpy(i, in, sizeof(i));
    memset(o, 0, sizeof(o));
    r = NormalizeColor(i, o);
    memcpy(out, o, sizeof(o));
    return r;
}

int ref_plane_from_points(const float *a, const float *b, const float *c, float *plane) {
    vec3_t va, vb, vc;
    vec4_t p;
    int r;
    memcpy(va, a, sizeof(va));
    memcpy(vb, b, sizeof(vb));
    memcpy(vc, c, sizeof(vc));
    memset(p, 0, sizeof(p));
    r = PlaneFromPoints(p, va, vb, vc);
    memcpy(plane, p, sizeof(p));
    return r;
}

void ref_rotate_point_around_vector(const float *dir, const float *point, float degrees, float *dst) {
    vec3_t d, p, o;
    memcpy(d, dir, sizeof(d));
    memcpy(p, point, sizeof(p));
    RotatePointAroundVector(o, d, p, degrees);
    memcpy(dst, o, sizeof(o));
}

void ref_rotate_around_direction(const float *axis_in, float yaw, float *axis_out) {
    vec3_t axis[3];
    memcpy(axis, axis_in, sizeof(axis));
    RotateAroundDirection(axis, yaw);
    memcpy(axis_out, axis, sizeof(axis));
}

void ref_vectoangles(const float *v, float *angles) {
    vec3_t iv, out;
    memcpy(iv, v, sizeof(iv));
    vectoangles(iv, out);
    memcpy(angles, out, sizeof(out));
}

void ref_angles_to_axis(const float *angles, float *axis) {
    vec3_t a, out[3];
    memcpy(a, angles, sizeof(a));
    AnglesToAxis(a, out);
    memcpy(axis, out, sizeof(out));
}

void ref_axis_clear(float *axis) {
    vec3_t out[3];
    AxisClear(out);
    memcpy(axis, out, sizeof(out));
}

void ref_axis_copy(const float *in, float *out) {
    vec3_t a[3], b[3];
    memcpy(a, in, sizeof(a));
    AxisCopy(a, b);
    memcpy(out, b, sizeof(b));
}

void ref_project_point_on_plane(const float *p, const float *normal, float *dst) {
    vec3_t pv, nv, out;
    memcpy(pv, p, sizeof(pv));
    memcpy(nv, normal, sizeof(nv));
    ProjectPointOnPlane(out, pv, nv);
    memcpy(dst, out, sizeof(out));
}

void ref_make_normal_vectors(const float *forward, float *right, float *up) {
    vec3_t f, r, u;
    memcpy(f, forward, sizeof(f));
    MakeNormalVectors(f, r, u);
    memcpy(right, r, sizeof(r));
    memcpy(up, u, sizeof(u));
}

void ref_vector_rotate(const float *in, const float *matrix, float *out) {
    vec3_t iv, m[3], o;
    memcpy(iv, in, sizeof(iv));
    memcpy(m, matrix, sizeof(m));
    VectorRotate(iv, m, o);
    memcpy(out, o, sizeof(o));
}

float ref_q_rsqrt(float x) { return Q_rsqrt(x); }
float ref_q_fabs(float x) { return Q_fabs(x); }
float ref_lerp_angle(float from, float to, float frac) { return LerpAngle(from, to, frac); }
float ref_angle_subtract(float a1, float a2) { return AngleSubtract(a1, a2); }

void ref_angles_subtract(const float *v1, const float *v2, float *v3) {
    vec3_t a, b, c;
    memcpy(a, v1, sizeof(a));
    memcpy(b, v2, sizeof(b));
    AnglesSubtract(a, b, c);
    memcpy(v3, c, sizeof(c));
}

float ref_angle_mod(float a) { return AngleMod(a); }
float ref_angle_normalize_360(float a) { return AngleNormalize360(a); }
float ref_angle_normalize_180(float a) { return AngleNormalize180(a); }
float ref_angle_delta(float a1, float a2) { return AngleDelta(a1, a2); }

int ref_set_plane_signbits(const float *normal) {
    cplane_t p;
    memset(&p, 0, sizeof(p));
    memcpy(p.normal, normal, sizeof(p.normal));
    SetPlaneSignbits(&p);
    return p.signbits;
}

int ref_box_on_plane_side(const float *emins, const float *emaxs, const float *normal,
                          float dist, int type, int signbits) {
    cplane_t p;
    vec3_t mins, maxs;
    memset(&p, 0, sizeof(p));
    memcpy(p.normal, normal, sizeof(p.normal));
    p.dist = dist;
    p.type = (byte)type;
    p.signbits = (byte)signbits;
    memcpy(mins, emins, sizeof(mins));
    memcpy(maxs, emaxs, sizeof(maxs));
    return BoxOnPlaneSide(mins, maxs, &p);
}

float ref_radius_from_bounds(const float *mins, const float *maxs) {
    vec3_t a, b;
    memcpy(a, mins, sizeof(a));
    memcpy(b, maxs, sizeof(b));
    return RadiusFromBounds(a, b);
}

void ref_clear_bounds(float *mins, float *maxs) {
    vec3_t a, b;
    ClearBounds(a, b);
    memcpy(mins, a, sizeof(a));
    memcpy(maxs, b, sizeof(b));
}

void ref_add_point_to_bounds(const float *v, float *mins, float *maxs) {
    vec3_t pv, a, b;
    memcpy(pv, v, sizeof(pv));
    memcpy(a, mins, sizeof(a));
    memcpy(b, maxs, sizeof(b));
    AddPointToBounds(pv, a, b);
    memcpy(mins, a, sizeof(a));
    memcpy(maxs, b, sizeof(b));
}

int ref_bounds_intersect(const float *mins, const float *maxs, const float *mins2, const float *maxs2) {
    vec3_t a, b, c, d;
    memcpy(a, mins, sizeof(a));
    memcpy(b, maxs, sizeof(b));
    memcpy(c, mins2, sizeof(c));
    memcpy(d, maxs2, sizeof(d));
    return BoundsIntersect(a, b, c, d);
}

int ref_bounds_intersect_sphere(const float *mins, const float *maxs, const float *origin, float radius) {
    vec3_t a, b, c;
    memcpy(a, mins, sizeof(a));
    memcpy(b, maxs, sizeof(b));
    memcpy(c, origin, sizeof(c));
    return BoundsIntersectSphere(a, b, c, radius);
}

int ref_bounds_intersect_point(const float *mins, const float *maxs, const float *origin) {
    vec3_t a, b, c;
    memcpy(a, mins, sizeof(a));
    memcpy(b, maxs, sizeof(b));
    memcpy(c, origin, sizeof(c));
    return BoundsIntersectPoint(a, b, c);
}

float ref_vector_normalize(float *v) {
    vec3_t a;
    float r;
    memcpy(a, v, sizeof(a));
    r = VectorNormalize(a);
    memcpy(v, a, sizeof(a));
    return r;
}

float ref_vector_normalize2(const float *v, float *out) {
    vec3_t a, o;
    float r;
    memcpy(a, v, sizeof(a));
    memset(o, 0, sizeof(o));
    r = VectorNormalize2(a, o);
    memcpy(out, o, sizeof(o));
    return r;
}

void ref_vector_ma(const float *a, float scale, const float *b, float *out) {
    vec3_t va, vb, o;
    memcpy(va, a, sizeof(va));
    memcpy(vb, b, sizeof(vb));
    _VectorMA(va, scale, vb, o);
    memcpy(out, o, sizeof(o));
}

float ref_dot_product(const float *a, const float *b) { return _DotProduct(a, b); }

void ref_vector_subtract(const float *a, const float *b, float *out) {
    _VectorSubtract(a, b, out);
}

void ref_vector_add(const float *a, const float *b, float *out) {
    _VectorAdd(a, b, out);
}

void ref_vector_copy(const float *in, float *out) {
    _VectorCopy(in, out);
}

void ref_vector_scale(const float *in, float scale, float *out) {
    _VectorScale(in, scale, out);
}

void ref_vector4_scale(const float *in, float scale, float *out) {
    vec4_t a, o;
    memcpy(a, in, sizeof(a));
    Vector4Scale(a, scale, o);
    memcpy(out, o, sizeof(o));
}

int ref_q_log2(int val) { return Q_log2(val); }

void ref_matrix_multiply(const float *in1, const float *in2, float *out) {
    float a[3][3], b[3][3], o[3][3];
    memcpy(a, in1, sizeof(a));
    memcpy(b, in2, sizeof(b));
    MatrixMultiply(a, b, o);
    memcpy(out, o, sizeof(o));
}

void ref_angle_vectors(const float *angles, float *forward, float *right, float *up) {
    vec3_t a, f, r, u;
    memcpy(a, angles, sizeof(a));
    AngleVectors(a, f, r, u);
    memcpy(forward, f, sizeof(f));
    memcpy(right, r, sizeof(r));
    memcpy(up, u, sizeof(u));
}

void ref_perpendicular_vector(const float *src, float *dst) {
    vec3_t s, d;
    memcpy(s, src, sizeof(s));
    PerpendicularVector(d, s);
    memcpy(dst, d, sizeof(d));
}

int ref_q_isnan(float x) { return Q_isnan(x); }
float ref_q_acos(float c) { return Q_acos(c); }

void ref_cross_product(const float *a, const float *b, float *out) {
    vec3_t va, vb, o;
    memcpy(va, a, sizeof(va));
    memcpy(vb, b, sizeof(vb));
    CrossProduct(va, vb, o);
    memcpy(out, o, sizeof(o));
}

float ref_vector_length(const float *v) {
    vec3_t a;
    memcpy(a, v, sizeof(a));
    return VectorLength(a);
}

float ref_vector_length_squared(const float *v) {
    vec3_t a;
    memcpy(a, v, sizeof(a));
    return VectorLengthSquared(a);
}
