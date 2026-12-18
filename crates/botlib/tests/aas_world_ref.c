/* C reference probe for AasWorld parity against unmodified botlib C sources. */
#define AASINTERN
#include "../qcommon/q_shared.h"
#include "l_libvar.h"
#include "aasfile.h"
#include "botlib.h"
#include "be_aas.h"
#include "be_interface.h"
#include "be_aas_def.h"
#include "be_aas_funcs.h"

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

botlib_import_t botimport;
int botDeveloper = 0;
aas_settings_t aassettings;

static unsigned float_bits(float value) {
    unsigned bits;
    memcpy(&bits, &value, sizeof bits);
    return bits;
}

static float bits_to_float(unsigned bits) {
    float value;
    memcpy(&value, &bits, sizeof value);
    return value;
}

static void stub_print(int type, char *fmt, ...) {
    (void)type;
    (void)fmt;
}

void *GetHunkMemory(unsigned long size) {
    return malloc(size ? size : 1);
}

void *GetClearedHunkMemory(unsigned long size) {
    return calloc(1, size ? size : 1);
}

void *GetMemory(unsigned long size) {
    return malloc(size ? size : 1);
}

void *GetClearedMemory(unsigned long size) {
    return calloc(1, size ? size : 1);
}

void FreeMemory(void *ptr) {
    free(ptr);
}

float LibVarValue(const char *var_name, const char *value) {
    (void)var_name;
    return (float)atof(value);
}

float LibVarGetValue(const char *var_name) {
    (void)var_name;
    return 0.0f;
}

char *LibVarGetString(const char *var_name) {
    static char zero[] = "0";
    (void)var_name;
    return zero;
}

libvar_t *LibVar(const char *var_name, const char *value) {
    (void)var_name;
    (void)value;
    return NULL;
}

void LibVarSet(const char *var_name, const char *value) {
    (void)var_name;
    (void)value;
}

void Com_Error(int level, const char *error, ...) {
    (void)level;
    (void)error;
    abort();
}

void QDECL Com_Printf(const char *msg, ...) {
    (void)msg;
}

int Sys_MilliSeconds(void) {
    return 0;
}

void PrintUsedMemorySize(void) {}
void PrintMemoryLabels(void) {}

qboolean AAS_EntityCollision(int entnum, vec3_t start, vec3_t boxmins, vec3_t boxmaxs,
                             vec3_t end, int contentmask, bsp_trace_t *trace) {
    (void)entnum; (void)start; (void)boxmins; (void)boxmaxs;
    (void)end; (void)contentmask; (void)trace;
    return qfalse;
}

void AAS_UnlinkInvalidEntities(void) {}
void AAS_InvalidateEntities(void) {}
void AAS_ResetEntityLinks(void) {}
int AAS_LoadBSPFile(void) { return 0; }
void AAS_DumpBSPData(void) {}
int AAS_NextBSPEntity(int ent) { (void)ent; return 0; }
int AAS_ValueForBSPEpairKey(int ent, char *key, char *value, int size) {
    (void)ent; (void)key; (void)value; (void)size; return 0;
}
int AAS_FloatForBSPEpairKey(int ent, char *key, float *value) {
    (void)ent; (void)key; (void)value; return 0;
}
int AAS_VectorForBSPEpairKey(int ent, char *key, vec3_t v) {
    (void)ent; (void)key; (void)v; return 0;
}
void AAS_BSPModelMinsMaxsOrigin(int modelnum, vec3_t angles, vec3_t mins, vec3_t maxs, vec3_t origin) {
    (void)modelnum; (void)angles; (void)mins; (void)maxs; (void)origin;
}
bsp_trace_t AAS_Trace(vec3_t start, vec3_t mins, vec3_t maxs, vec3_t end, int passent, int contentmask) {
    bsp_trace_t t;
    (void)start; (void)mins; (void)maxs; (void)end; (void)passent; (void)contentmask;
    memset(&t, 0, sizeof t);
    t.fraction = 1.0f;
    return t;
}
int AAS_PointContents(vec3_t point) { (void)point; return 0; }
int AAS_ClientMovementHitBBox(struct aas_clientmove_s *move, int entnum, vec3_t origin,
                               int presencetype, int onground, vec3_t velocity,
                               vec3_t cmdmove, int cmdframes, int maxframes,
                               float frametime, vec3_t mins, vec3_t maxs, int visualize) {
    (void)move; (void)entnum; (void)origin; (void)presencetype; (void)onground;
    (void)velocity; (void)cmdmove; (void)cmdframes; (void)maxframes; (void)frametime;
    (void)mins; (void)maxs; (void)visualize;
    return 0;
}
void AAS_InitClustering(void) {}
void AAS_Optimize(void) {}
void AAS_InitSettings(void) {}
void AAS_InitAlternativeRouting(void) {}
void AAS_ShutdownAlternativeRouting(void) {}

void AAS_DData(unsigned char *data, int size);
void AAS_SwapAASData(void);
void AAS_DumpAASData(void);
void AAS_InitTravelFlagFromType(void);
int AAS_AreaTeleporter(int areanum);
int AAS_AreaClusterPortal(int areanum);

static void *read_lump(FILE *f, const aas_lump_t *lump, int *count, size_t elem_size) {
    int ofs = LittleLong(lump->fileofs);
    int len = LittleLong(lump->filelen);
    *count = len / (int)elem_size;
    if (len <= 0) {
        return NULL;
    }
    void *buf = malloc((size_t)len);
    if (!buf) abort();
    if (fseek(f, ofs, SEEK_SET) != 0) abort();
    if (fread(buf, 1, (size_t)len, f) != (size_t)len) abort();
    return buf;
}

static void load_aas_file(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) {
        fprintf(stderr, "failed to open %s\n", path);
        exit(2);
    }
    aas_header_t header;
    if (fread(&header, sizeof(header), 1, f) != 1) abort();
    int version = LittleLong(header.version);
    if (version == AASVERSION) {
        AAS_DData((unsigned char *)&header + 8, (int)sizeof(header) - 8);
    }
    aasworld.bspchecksum = LittleLong(header.bspchecksum);
    aasworld.bboxes = read_lump(f, &header.lumps[AASLUMP_BBOXES], &aasworld.numbboxes, sizeof(aas_bbox_t));
    aasworld.vertexes = read_lump(f, &header.lumps[AASLUMP_VERTEXES], &aasworld.numvertexes, sizeof(aas_vertex_t));
    aasworld.planes = read_lump(f, &header.lumps[AASLUMP_PLANES], &aasworld.numplanes, sizeof(aas_plane_t));
    aasworld.edges = read_lump(f, &header.lumps[AASLUMP_EDGES], &aasworld.numedges, sizeof(aas_edge_t));
    aasworld.edgeindex = read_lump(f, &header.lumps[AASLUMP_EDGEINDEX], &aasworld.edgeindexsize, sizeof(aas_edgeindex_t));
    aasworld.faces = read_lump(f, &header.lumps[AASLUMP_FACES], &aasworld.numfaces, sizeof(aas_face_t));
    aasworld.faceindex = read_lump(f, &header.lumps[AASLUMP_FACEINDEX], &aasworld.faceindexsize, sizeof(aas_faceindex_t));
    aasworld.areas = read_lump(f, &header.lumps[AASLUMP_AREAS], &aasworld.numareas, sizeof(aas_area_t));
    aasworld.areasettings = read_lump(f, &header.lumps[AASLUMP_AREASETTINGS], &aasworld.numareasettings, sizeof(aas_areasettings_t));
    aasworld.reachability = read_lump(f, &header.lumps[AASLUMP_REACHABILITY], &aasworld.reachabilitysize, sizeof(aas_reachability_t));
    aasworld.nodes = read_lump(f, &header.lumps[AASLUMP_NODES], &aasworld.numnodes, sizeof(aas_node_t));
    aasworld.portals = read_lump(f, &header.lumps[AASLUMP_PORTALS], &aasworld.numportals, sizeof(aas_portal_t));
    aasworld.portalindex = read_lump(f, &header.lumps[AASLUMP_PORTALINDEX], &aasworld.portalindexsize, sizeof(aas_portalindex_t));
    aasworld.clusters = read_lump(f, &header.lumps[AASLUMP_CLUSTERS], &aasworld.numclusters, sizeof(aas_cluster_t));
    fclose(f);

    AAS_SwapAASData();
    aasworld.loaded = qtrue;
    AAS_InitAASLinkHeap();
    AAS_InitAASLinkedEntities();
    AAS_InitTravelFlagFromType();
}

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: %s <file.aas>\n", argv[0]);
        return 2;
    }
    memset(&botimport, 0, sizeof botimport);
    botimport.Print = stub_print;
    memset(&aasworld, 0, sizeof aasworld);
    load_aas_file(argv[1]);

    char cmd[32];
    while (scanf("%31s", cmd) == 1) {
        if (strcmp(cmd, "POINT") == 0) {
            unsigned bx, by, bz;
            if (scanf("%x %x %x", &bx, &by, &bz) != 3) break;
            vec3_t pt = {bits_to_float(bx), bits_to_float(by), bits_to_float(bz)};
            int area = AAS_PointAreaNum(pt);
            int pres = AAS_PointPresenceType(pt);
            printf("POINT %d %d\n", area, pres);
        } else if (strcmp(cmd, "AREA") == 0) {
            int area;
            if (scanf("%d", &area) != 1) break;
            aas_areainfo_t info;
            int ok = AAS_AreaInfo(area, &info);
            int cluster = AAS_AreaCluster(area);
            int pres = AAS_AreaPresenceType(area);
            int reach = AAS_AreaReachability(area);
            printf("AREA %d %d %d %d %d %d %d %08x %08x %08x %08x %08x %08x %08x %08x %08x\n",
                   ok, cluster, pres, reach, info.contents, info.flags, info.presencetype,
                   float_bits(info.mins[0]), float_bits(info.mins[1]), float_bits(info.mins[2]),
                   float_bits(info.maxs[0]), float_bits(info.maxs[1]), float_bits(info.maxs[2]),
                   float_bits(info.center[0]), float_bits(info.center[1]), float_bits(info.center[2]));
        } else if (strcmp(cmd, "FLAGS") == 0) {
            int area;
            if (scanf("%d", &area) != 1) break;
            printf("FLAGS %d %d %d %d %d %d %d %d %d %d %d\n",
                   AAS_AreaCrouch(area) ? 1 : 0,
                   AAS_AreaSwim(area) ? 1 : 0,
                   AAS_AreaLiquid(area) ? 1 : 0,
                   AAS_AreaLava(area) ? 1 : 0,
                   AAS_AreaSlime(area) ? 1 : 0,
                   AAS_AreaGrounded(area) ? 1 : 0,
                   AAS_AreaLadder(area) ? 1 : 0,
                   AAS_AreaJumpPad(area) ? 1 : 0,
                   AAS_AreaTeleporter(area) ? 1 : 0,
                   AAS_AreaClusterPortal(area) ? 1 : 0,
                   AAS_AreaDoNotEnter(area) ? 1 : 0);
        } else if (strcmp(cmd, "BBOX") == 0) {
            unsigned x0, y0, z0, x1, y1, z1;
            int maxareas;
            if (scanf("%x %x %x %x %x %x %d", &x0, &y0, &z0, &x1, &y1, &z1, &maxareas) != 7) break;
            vec3_t mins = {bits_to_float(x0), bits_to_float(y0), bits_to_float(z0)};
            vec3_t maxs = {bits_to_float(x1), bits_to_float(y1), bits_to_float(z1)};
            int areas[256];
            if (maxareas > 256) maxareas = 256;
            int n = AAS_BBoxAreas(mins, maxs, areas, maxareas);
            printf("BBOX %d", n);
            for (int i = 0; i < n; i++) printf(" %d", areas[i]);
            printf("\n");
        } else if (strcmp(cmd, "TRACE") == 0) {
            unsigned sx, sy, sz, ex, ey, ez;
            int maxareas;
            if (scanf("%x %x %x %x %x %x %d", &sx, &sy, &sz, &ex, &ey, &ez, &maxareas) != 7) break;
            vec3_t start = {bits_to_float(sx), bits_to_float(sy), bits_to_float(sz)};
            vec3_t end = {bits_to_float(ex), bits_to_float(ey), bits_to_float(ez)};
            int areas[256];
            vec3_t points[256];
            if (maxareas > 256) maxareas = 256;
            int n = AAS_TraceAreas(start, end, areas, points, maxareas);
            printf("TRACE %d", n);
            for (int i = 0; i < n; i++) {
                printf(" %d %08x %08x %08x", areas[i],
                       float_bits(points[i][0]), float_bits(points[i][1]), float_bits(points[i][2]));
            }
            printf("\n");
        } else if (strcmp(cmd, "INSIDE") == 0) {
            int facenum;
            unsigned bx, by, bz, beps;
            if (scanf("%d %x %x %x %x", &facenum, &bx, &by, &bz, &beps) != 5) break;
            vec3_t pt = {bits_to_float(bx), bits_to_float(by), bits_to_float(bz)};
            int ok = AAS_PointInsideFace(facenum, pt, bits_to_float(beps));
            printf("INSIDE %d\n", ok ? 1 : 0);
        } else if (strcmp(cmd, "GROUND") == 0) {
            int area;
            unsigned bx, by, bz;
            if (scanf("%d %x %x %x", &area, &bx, &by, &bz) != 4) break;
            vec3_t pt = {bits_to_float(bx), bits_to_float(by), bits_to_float(bz)};
            aas_face_t *face = AAS_AreaGroundFace(area, pt);
            int idx = face ? (int)(face - aasworld.faces) : 0;
            printf("GROUND %d\n", idx);
        } else if (strcmp(cmd, "GAREA") == 0) {
            int area;
            if (scanf("%d", &area) != 1) break;
            float ga = AAS_AreaGroundFaceArea(area);
            printf("GAREA %08x\n", float_bits(ga));
        } else if (strcmp(cmd, "TFL") == 0) {
            int raw;
            if (scanf("%d", &raw) != 1) break;
            printf("TFL %d\n", AAS_TravelFlagForType(raw));
        } else if (strcmp(cmd, "PROJ") == 0) {
            unsigned px, py, pz, sx, sy, sz, ex, ey, ez;
            if (scanf("%x %x %x %x %x %x %x %x %x", &px, &py, &pz, &sx, &sy, &sz, &ex, &ey, &ez) != 9) break;
            vec3_t pt = {bits_to_float(px), bits_to_float(py), bits_to_float(pz)};
            vec3_t st = {bits_to_float(sx), bits_to_float(sy), bits_to_float(sz)};
            vec3_t en = {bits_to_float(ex), bits_to_float(ey), bits_to_float(ez)};
            vec3_t out;
            AAS_ProjectPointOntoVector(pt, st, en, out);
            printf("PROJ %08x %08x %08x\n", float_bits(out[0]), float_bits(out[1]), float_bits(out[2]));
        } else {
            fprintf(stderr, "unknown cmd: %s\n", cmd);
            break;
        }
    }

    AAS_FreeAASLinkedEntities();
    AAS_FreeAASLinkHeap();
    AAS_DumpAASData();
    return 0;
}
