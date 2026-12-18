#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "tr_local.h"

refimport_t ri;
trGlobals_t tr;

cvar_t *r_subdivisions;
cvar_t *r_ambientScale;
cvar_t *r_directedScale;
cvar_t *r_debugLight;

static cvar_t cv_subdivisions = { .name = "r_subdivisions", .string = "4", .value = 4.0f, .integer = 4 };
static cvar_t cv_ambient_scale = { .name = "r_ambientScale", .string = "0.6", .value = 0.6f, .integer = 0 };
static cvar_t cv_directed_scale = { .name = "r_directedScale", .string = "1", .value = 1.0f, .integer = 1 };
static cvar_t cv_debug_light = { .name = "r_debugLight", .string = "0", .value = 0.0f, .integer = 0 };

static world_t g_world;

static void *stub_malloc(int bytes) {
    return calloc(1, (size_t)bytes);
}

static void stub_free(void *buf) {
    free(buf);
}

static void QDECL stub_printf(int print_level, const char *fmt, ...) {
    (void)print_level;
    (void)fmt;
}

static long stub_ftol(float f) {
    return (long)f;
}

void QDECL Com_Error(int code, const char *fmt, ...) {
    (void)code;
    (void)fmt;
    abort();
}

void QDECL Com_Printf(const char *fmt, ...) {
    (void)fmt;
}

static void init_stubs(void) {
    memset(&ri, 0, sizeof(ri));
    ri.Malloc = stub_malloc;
    ri.Free = stub_free;
    ri.Printf = stub_printf;
    ri.ftol = stub_ftol;

    r_subdivisions = &cv_subdivisions;
    r_ambientScale = &cv_ambient_scale;
    r_directedScale = &cv_directed_scale;
    r_debugLight = &cv_debug_light;

    memset(&tr, 0, sizeof(tr));
    for (int i = 0; i < FUNCTABLE_SIZE; i++) {
        tr.sinTable[i] = (float)sin(DEG2RAD(i * 360.0f / ((float)(FUNCTABLE_SIZE - 1))));
    }
    tr.identityLight = 1.0f;
    tr.identityLightByte = 255;
    VectorSet(tr.sunDirection, 0.0f, 0.0f, 1.0f);
    tr.world = &g_world;
}

static float read_hex_f32(void) {
    uint32_t bits = 0;
    float f = 0.0f;
    if (scanf("%x", &bits) != 1) {
        abort();
    }
    memcpy(&f, &bits, sizeof(f));
    return f;
}

static void write_hex_f32(float f) {
    uint32_t bits = 0;
    memcpy(&bits, &f, sizeof(bits));
    printf("%08x", bits);
}

static void handle_subdiv(void) {
    int width = 0, height = 0;
    if (scanf("%d %d", &width, &height) != 2) {
        abort();
    }
    cv_subdivisions.value = read_hex_f32();

    drawVert_t points[MAX_PATCH_SIZE * MAX_PATCH_SIZE];
    memset(points, 0, sizeof(points));
    for (int i = 0; i < width * height; i++) {
        points[i].xyz[0] = read_hex_f32();
        points[i].xyz[1] = read_hex_f32();
        points[i].xyz[2] = read_hex_f32();
        points[i].st[0] = read_hex_f32();
        points[i].st[1] = read_hex_f32();
        points[i].lightmap[0] = read_hex_f32();
        points[i].lightmap[1] = read_hex_f32();
        points[i].normal[0] = read_hex_f32();
        points[i].normal[1] = read_hex_f32();
        points[i].normal[2] = read_hex_f32();
        unsigned int c0, c1, c2, c3;
        if (scanf("%u %u %u %u", &c0, &c1, &c2, &c3) != 4) {
            abort();
        }
        points[i].color[0] = (byte)c0;
        points[i].color[1] = (byte)c1;
        points[i].color[2] = (byte)c2;
        points[i].color[3] = (byte)c3;
    }

    srfGridMesh_t *grid = R_SubdividePatchToGrid(width, height, points);
    printf("%d %d ", grid->width, grid->height);
    write_hex_f32(grid->lodOrigin[0]);
    putchar(' ');
    write_hex_f32(grid->lodOrigin[1]);
    putchar(' ');
    write_hex_f32(grid->lodOrigin[2]);
    putchar(' ');
    write_hex_f32(grid->lodRadius);
    putchar('\n');

    for (int i = 0; i < grid->width; i++) {
        if (i > 0) putchar(' ');
        write_hex_f32(grid->widthLodError[i]);
    }
    putchar('\n');

    for (int i = 0; i < grid->height; i++) {
        if (i > 0) putchar(' ');
        write_hex_f32(grid->heightLodError[i]);
    }
    putchar('\n');

    for (int i = 0; i < grid->width * grid->height; i++) {
        const drawVert_t *v = &grid->verts[i];
        write_hex_f32(v->xyz[0]); putchar(' ');
        write_hex_f32(v->xyz[1]); putchar(' ');
        write_hex_f32(v->xyz[2]); putchar(' ');
        write_hex_f32(v->st[0]); putchar(' ');
        write_hex_f32(v->st[1]); putchar(' ');
        write_hex_f32(v->lightmap[0]); putchar(' ');
        write_hex_f32(v->lightmap[1]); putchar(' ');
        write_hex_f32(v->normal[0]); putchar(' ');
        write_hex_f32(v->normal[1]); putchar(' ');
        write_hex_f32(v->normal[2]); putchar(' ');
        printf("%u %u %u %u\n", v->color[0], v->color[1], v->color[2], v->color[3]);
    }

    R_FreeSurfaceGridMesh(grid);
}

static void handle_lightgrid(void) {
    int nx = 0, ny = 0, nz = 0;
    if (scanf("%d %d %d", &nx, &ny, &nz) != 3) {
        abort();
    }
    g_world.lightGridBounds[0] = nx;
    g_world.lightGridBounds[1] = ny;
    g_world.lightGridBounds[2] = nz;
    g_world.lightGridOrigin[0] = read_hex_f32();
    g_world.lightGridOrigin[1] = read_hex_f32();
    g_world.lightGridOrigin[2] = read_hex_f32();
    g_world.lightGridSize[0] = read_hex_f32();
    g_world.lightGridSize[1] = read_hex_f32();
    g_world.lightGridSize[2] = read_hex_f32();
    g_world.lightGridInverseSize[0] = 1.0f / g_world.lightGridSize[0];
    g_world.lightGridInverseSize[1] = 1.0f / g_world.lightGridSize[1];
    g_world.lightGridInverseSize[2] = 1.0f / g_world.lightGridSize[2];

    cv_ambient_scale.value = read_hex_f32();
    cv_directed_scale.value = read_hex_f32();

    int num_points = 0;
    if (scanf("%d", &num_points) != 1) {
        abort();
    }

    size_t total_bytes = (size_t)nx * (size_t)ny * (size_t)nz * 8;
    free(g_world.lightGridData);
    g_world.lightGridData = (byte *)malloc(total_bytes);
    for (size_t i = 0; i < total_bytes; i++) {
        unsigned int b = 0;
        if (scanf("%x", &b) != 1) {
            abort();
        }
        g_world.lightGridData[i] = (byte)b;
    }

    for (int i = 0; i < num_points; i++) {
        vec3_t pt, amb, dir, ldir;
        pt[0] = read_hex_f32();
        pt[1] = read_hex_f32();
        pt[2] = read_hex_f32();
        R_LightForPoint(pt, amb, dir, ldir);
        write_hex_f32(amb[0]); putchar(' ');
        write_hex_f32(amb[1]); putchar(' ');
        write_hex_f32(amb[2]); putchar(' ');
        write_hex_f32(dir[0]); putchar(' ');
        write_hex_f32(dir[1]); putchar(' ');
        write_hex_f32(dir[2]); putchar(' ');
        write_hex_f32(ldir[0]); putchar(' ');
        write_hex_f32(ldir[1]); putchar(' ');
        write_hex_f32(ldir[2]); putchar('\n');
    }
}

static void handle_setup_entity(void) {
    int renderfx = 0, rdflags = 0, has_grid = 0, num_dlights = 0;
    if (scanf("%d %d", &renderfx, &rdflags) != 2) {
        abort();
    }
    trRefEntity_t ent;
    memset(&ent, 0, sizeof(ent));
    ent.e.renderfx = renderfx;
    ent.e.origin[0] = read_hex_f32();
    ent.e.origin[1] = read_hex_f32();
    ent.e.origin[2] = read_hex_f32();
    ent.e.lightingOrigin[0] = read_hex_f32();
    ent.e.lightingOrigin[1] = read_hex_f32();
    ent.e.lightingOrigin[2] = read_hex_f32();
    for (int r = 0; r < 3; r++) {
        for (int c = 0; c < 3; c++) {
            ent.e.axis[r][c] = read_hex_f32();
        }
    }
    if (scanf("%d %d", &has_grid, &num_dlights) != 2) {
        abort();
    }

    byte *saved_grid = g_world.lightGridData;
    if (!has_grid) {
        g_world.lightGridData = NULL;
    }

    trRefdef_t refdef;
    memset(&refdef, 0, sizeof(refdef));
    refdef.rdflags = rdflags;
    refdef.num_dlights = num_dlights;
    dlight_t dls[MAX_DLIGHTS];
    memset(dls, 0, sizeof(dls));
    for (int i = 0; i < num_dlights; i++) {
        dls[i].origin[0] = read_hex_f32();
        dls[i].origin[1] = read_hex_f32();
        dls[i].origin[2] = read_hex_f32();
        dls[i].color[0] = read_hex_f32();
        dls[i].color[1] = read_hex_f32();
        dls[i].color[2] = read_hex_f32();
        dls[i].radius = read_hex_f32();
    }
    refdef.dlights = dls;

    R_SetupEntityLighting(&refdef, &ent);
    g_world.lightGridData = saved_grid;

    byte *ab = (byte *)&ent.ambientLightInt;
    write_hex_f32(ent.ambientLight[0]); putchar(' ');
    write_hex_f32(ent.ambientLight[1]); putchar(' ');
    write_hex_f32(ent.ambientLight[2]); putchar(' ');
    write_hex_f32(ent.directedLight[0]); putchar(' ');
    write_hex_f32(ent.directedLight[1]); putchar(' ');
    write_hex_f32(ent.directedLight[2]); putchar(' ');
    write_hex_f32(ent.lightDir[0]); putchar(' ');
    write_hex_f32(ent.lightDir[1]); putchar(' ');
    write_hex_f32(ent.lightDir[2]); putchar(' ');
    printf("%u %u %u %u\n", ab[0], ab[1], ab[2], ab[3]);
}

int main(void) {
    init_stubs();
    char cmd[64];
    while (scanf("%63s", cmd) == 1) {
        if (strcmp(cmd, "SUBDIV") == 0) {
            handle_subdiv();
        } else if (strcmp(cmd, "LIGHTGRID") == 0) {
            handle_lightgrid();
        } else if (strcmp(cmd, "SETUP_ENTITY") == 0) {
            handle_setup_entity();
        } else {
            fprintf(stderr, "unknown cmd: %s\n", cmd);
            return 1;
        }
    }
    free(g_world.lightGridData);
    return 0;
}
