#include "q_shared.h"
#include "qcommon.h"
#include "cm_local.h"
#include <string.h>

int ref_poly_base(const float *normal, float dist, float *out, int cap) {
    winding_t *w = BaseWindingForPlane((vec_t *)normal, dist);
    int n = w->numpoints;
    int i, j;
    if (n > cap) n = cap;
    for (i = 0; i < n; i++)
        for (j = 0; j < 3; j++) out[i * 3 + j] = w->p[i][j];
    FreeWinding(w);
    return n;
}
int ref_poly_clip(const float *pts, int numpoints, const float *normal, float dist, float epsilon,
                  float *front, int fcap, float *back, int bcap, int *fnum, int *bnum) {
    winding_t *in, *f = NULL, *b = NULL;
    int i, j, fn = 0, bn = 0;
    *fnum = 0; *bnum = 0;
    if (numpoints < 0 || numpoints > MAX_POINTS_ON_WINDING) return -1;
    in = AllocWinding(numpoints);
    in->numpoints = numpoints;
    for (i = 0; i < numpoints; i++)
        for (j = 0; j < 3; j++) in->p[i][j] = pts[i * 3 + j];
    ClipWindingEpsilon(in, (vec_t *)normal, dist, epsilon, &f, &b);
    if (f) { fn = f->numpoints; if (fn > fcap) fn = fcap; for (i = 0; i < fn; i++) for (j = 0; j < 3; j++) front[i*3+j] = f->p[i][j]; *fnum = f->numpoints; FreeWinding(f); }
    if (b) { bn = b->numpoints; if (bn > bcap) bn = bcap; for (i = 0; i < bn; i++) for (j = 0; j < 3; j++) back[i*3+j] = b->p[i][j]; *bnum = b->numpoints; FreeWinding(b); }
    FreeWinding(in);
    return (f ? 1 : 0) | (b ? 2 : 0);
}
int ref_poly_chop(const float *pts, int numpoints, const float *normal, float dist, float epsilon,
                  float *out, int cap) {
    winding_t *in, *w;
    int i, j, n = 0;
    if (numpoints < 0 || numpoints > MAX_POINTS_ON_WINDING) return -1;
    in = AllocWinding(numpoints);
    in->numpoints = numpoints;
    for (i = 0; i < numpoints; i++) for (j = 0; j < 3; j++) in->p[i][j] = pts[i*3+j];
    w = in;
    ChopWindingInPlace(&w, (vec_t *)normal, dist, epsilon);
    if (w) {
        n = w->numpoints;
        if (n > cap) n = cap;
        for (i = 0; i < n; i++) for (j = 0; j < 3; j++) out[i*3+j] = w->p[i][j];
        if (w != in) FreeWinding(w); else FreeWinding(in);
    }
    return w ? n : -1;
}
void ref_poly_measure(const float *pts, int numpoints, float *normal, float *dist,
                      float *mins, float *maxs, float *center, float *area) {
    winding_t *w;
    int i, j;
    w = AllocWinding(numpoints > 0 ? numpoints : 1);
    w->numpoints = numpoints;
    for (i = 0; i < numpoints; i++) for (j = 0; j < 3; j++) w->p[i][j] = pts[i*3+j];
    *area = WindingArea(w);
    WindingBounds(w, mins, maxs);
    WindingCenter(w, center);
    if (numpoints >= 3) WindingPlane(w, normal, dist);
    else { normal[0] = normal[1] = normal[2] = 0; *dist = 0; }
    FreeWinding(w);
}
int ref_poly_reverse(const float *pts, int numpoints, float *out, int cap) {
    winding_t *w, *r;
    int i, j;
    w = AllocWinding(numpoints > 0 ? numpoints : 1);
    w->numpoints = numpoints;
    for (i = 0; i < numpoints; i++) for (j = 0; j < 3; j++) w->p[i][j] = pts[i*3+j];
    r = ReverseWinding(w);
    if (r->numpoints > cap) r->numpoints = cap;
    for (i = 0; i < r->numpoints; i++) for (j = 0; j < 3; j++) out[i*3+j] = r->p[i][j];
    i = r->numpoints;
    FreeWinding(r); FreeWinding(w);
    return i;
}
int ref_poly_side(const float *pts, int numpoints, const float *normal, float dist) {
    winding_t *w;
    int i, j, r;
    w = AllocWinding(numpoints > 0 ? numpoints : 1);
    w->numpoints = numpoints;
    for (i = 0; i < numpoints; i++) for (j = 0; j < 3; j++) w->p[i][j] = pts[i*3+j];
    r = WindingOnPlaneSide(w, (vec_t *)normal, dist);
    FreeWinding(w);
    return r;
}
int ref_poly_hull_add(const float *hpts, int hn, const float *wpts, int wn, const float *normal, float *out, int cap) {
    winding_t *hull = NULL, *w, *res;
    int i, j, n;
    if (hn > 0) {
        hull = AllocWinding(hn);
        hull->numpoints = hn;
        for (i = 0; i < hn; i++) for (j = 0; j < 3; j++) hull->p[i][j] = hpts[i*3+j];
    }
    w = AllocWinding(wn > 0 ? wn : 1);
    w->numpoints = wn;
    for (i = 0; i < wn; i++) for (j = 0; j < 3; j++) w->p[i][j] = wpts[i*3+j];
    AddWindingToConvexHull(w, &hull, (vec_t *)normal);
    n = hull ? hull->numpoints : 0;
    if (n > cap) n = cap;
    for (i = 0; i < n; i++) for (j = 0; j < 3; j++) out[i*3+j] = hull->p[i][j];
    if (hull) FreeWinding(hull);
    FreeWinding(w);
    return n;
}
int ref_poly_remove_colinear(const float *pts, int numpoints, float *out, int cap) {
    winding_t *w;
    int i, j, n;
    if (numpoints < 0 || numpoints > MAX_POINTS_ON_WINDING) return -1;
    w = AllocWinding(numpoints > 0 ? numpoints : 1);
    w->numpoints = numpoints;
    for (i = 0; i < numpoints; i++) for (j = 0; j < 3; j++) w->p[i][j] = pts[i*3+j];
    RemoveColinearPoints(w);
    n = w->numpoints;
    if (n > cap) n = cap;
    for (i = 0; i < n; i++) for (j = 0; j < 3; j++) out[i*3+j] = w->p[i][j];
    i = n;
    FreeWinding(w);
    return i;
}
