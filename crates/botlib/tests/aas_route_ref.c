/* C reference probe for AasRouting parity against unmodified botlib C sources. */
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

static int stub_fs_fopen(const char *qpath, fileHandle_t *file, fsMode_t mode) {
    (void)qpath;
    (void)mode;
    if (file) *file = 0;
    return 0;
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

int AvailableMemory(void) {
    return 64 * 1024 * 1024;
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

int QDECL Com_sprintf(char *dest, int size, const char *fmt, ...) {
    va_list argptr;
    va_start(argptr, fmt);
    int len = vsnprintf(dest, (size_t)size, fmt, argptr);
    va_end(argptr);
    return len;
}

unsigned short CRC_ProcessString(unsigned char *data, int length) {
    (void)data;
    (void)length;
    return 0;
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
int AAS_AreaRouteToGoalArea(int areanum, vec3_t origin, int goalareanum, int travelflags, int *traveltime, int *reachnum);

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
    AAS_InitRouting();
    aasworld.initialized = qtrue;
}

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: %s <file.aas>\n", argv[0]);
        return 2;
    }
    memset(&botimport, 0, sizeof botimport);
    botimport.Print = stub_print;
    botimport.FS_FOpenFile = stub_fs_fopen;
    memset(&aasworld, 0, sizeof aasworld);
    load_aas_file(argv[1]);

    char cmd[32];
    while (scanf("%31s", cmd) == 1) {
        if (strcmp(cmd, "CTFL") == 0) {
            int area;
            if (scanf("%d", &area) != 1) break;
            printf("CTFL %d\n", AAS_AreaContentsTravelFlags(area));
        } else if (strcmp(cmd, "TT") == 0) {
            int area;
            unsigned sx, sy, sz, ex, ey, ez;
            if (scanf("%d %x %x %x %x %x %x", &area, &sx, &sy, &sz, &ex, &ey, &ez) != 7) break;
            vec3_t start = {bits_to_float(sx), bits_to_float(sy), bits_to_float(sz)};
            vec3_t end = {bits_to_float(ex), bits_to_float(ey), bits_to_float(ez)};
            printf("TT %u\n", (unsigned)AAS_AreaTravelTime(area, start, end));
        } else if (strcmp(cmd, "ROUTE") == 0) {
            int area, has_orig, goal, tfl;
            unsigned ox, oy, oz;
            if (scanf("%d %d %x %x %x %d %d", &area, &has_orig, &ox, &oy, &oz, &goal, &tfl) != 7) break;
            vec3_t orig = {bits_to_float(ox), bits_to_float(oy), bits_to_float(oz)};
            int tt = 0, reach = 0;
            int ok = AAS_AreaRouteToGoalArea(area, has_orig ? orig : NULL, goal, tfl, &tt, &reach);
            printf("ROUTE %d %d %d\n", ok ? 1 : 0, tt, reach);
        } else if (strcmp(cmd, "TTGOAL") == 0) {
            int area, goal, tfl;
            unsigned ox, oy, oz;
            if (scanf("%d %x %x %x %d %d", &area, &ox, &oy, &oz, &goal, &tfl) != 6) break;
            vec3_t orig = {bits_to_float(ox), bits_to_float(oy), bits_to_float(oz)};
            int tt = AAS_AreaTravelTimeToGoalArea(area, orig, goal, tfl);
            printf("TTGOAL %d\n", tt);
        } else if (strcmp(cmd, "NEXTREACH") == 0) {
            int area, reachnum;
            if (scanf("%d %d", &area, &reachnum) != 2) break;
            printf("NEXTREACH %d\n", AAS_NextAreaReachability(area, reachnum));
        } else if (strcmp(cmd, "ENABLE") == 0) {
            int area, enable;
            if (scanf("%d %d", &area, &enable) != 2) break;
            printf("ENABLE %d\n", AAS_EnableRoutingArea(area, enable) ? 1 : 0);
        } else if (strcmp(cmd, "PREDICT") == 0) {
            int area, goal, tfl, maxareas, maxtime, stopevent, stopcontents, stoptfl, stopareanum;
            unsigned ox, oy, oz;
            if (scanf("%d %x %x %x %d %d %d %d %d %d %d %d",
                      &area, &ox, &oy, &oz, &goal, &tfl, &maxareas, &maxtime,
                      &stopevent, &stopcontents, &stoptfl, &stopareanum) != 12) break;
            vec3_t orig = {bits_to_float(ox), bits_to_float(oy), bits_to_float(oz)};
            aas_predictroute_t route;
            memset(&route, 0, sizeof route);
            int ok = AAS_PredictRoute(&route, area, orig, goal, tfl, maxareas, maxtime,
                                      stopevent, stopcontents, stoptfl, stopareanum);
            printf("PREDICT %d %08x %08x %08x %d %d %d %d %d %d\n",
                   ok ? 1 : 0,
                   float_bits(route.endpos[0]),
                   float_bits(route.endpos[1]),
                   float_bits(route.endpos[2]),
                   route.endarea,
                   route.stopevent,
                   route.endcontents,
                   route.endtravelflags,
                   route.numareas,
                   route.time);
        } else {
            fprintf(stderr, "unknown cmd: %s\n", cmd);
            break;
        }
    }

    AAS_FreeRoutingCaches();
    AAS_FreeAASLinkedEntities();
    AAS_FreeAASLinkHeap();
    AAS_DumpAASData();
    return 0;
}
