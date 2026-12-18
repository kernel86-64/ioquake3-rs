/* Tiny C reference probe for the AAS endian conversion. */
#define AASINTERN
#include "../qcommon/q_shared.h"
#include "aasfile.h"
#include "botlib.h"
#include "be_aas.h"
#include "be_interface.h"
#include "be_aas_def.h"
#include "be_aas_file.h"
#include <stdio.h>
#include <string.h>

static unsigned float_bits(float value) { unsigned bits; memcpy(&bits, &value, sizeof bits); return bits; }
#define FBIT(value) float_bits(value)

aas_t aasworld;
void AAS_SwapAASData(void);

int main(void) {
    aas_bbox_t bbox = { .presencetype = 0x10203040, .flags = -1234567,
        .mins = {-1.25f, 2.5f, -3.75f}, .maxs = {4.125f, -5.25f, 6.5f} };
    aas_vertex_t vertex = {7.25f, -8.5f, 9.75f};
    aas_plane_t plane = {{-10.125f, 11.25f, -12.5f}, 13.75f, 0x12345678};
    aas_edge_t edge = {{-23456789, 1987654321}};
    int edgeindex = -0x1234567;
    aas_face_t face = {0x11223344, -0x1234567, 0x2345678, -0x3456789, 0x456789a, -0x56789ab};
    int faceindex = -0x6789abc;
    aas_area_t area = {0x12345678, -0x1234567, 0x2345678,
        {-14.25f, 15.5f, -16.75f}, {17.125f, -18.25f, 19.5f}, {-20.75f, 21.875f, -22.0f}};
    aas_areasettings_t settings = {0x12345678, -0x1234567, 0x2345678, -0x3456789, 0x456789a, -0x56789ab, 0x6789abc};
    aas_reachability_t reach;
    aas_node_t node = {0x12345678, {-0x1234567, 0x2345678}};
    aas_portal_t portal = {0x12345678, -0x1234567, 0x2345678, {-0x3456789, 0x456789a}};
    int portalindex = -0x56789ab;
    aas_cluster_t cluster = {0x12345678, -0x1234567, 0x2345678, -0x3456789};
    memset(&reach, 0, sizeof(reach));
    reach.areanum = 0x12345678; reach.facenum = -0x1234567; reach.edgenum = 0x2345678;
    reach.start[0] = -23.125f; reach.start[1] = 24.25f; reach.start[2] = -25.5f;
    reach.end[0] = 26.75f; reach.end[1] = -27.875f; reach.end[2] = 28.0f;
    reach.traveltype = -0x3456789; reach.traveltime = 0xfedc;
    aasworld.numbboxes = aasworld.numvertexes = aasworld.numplanes = aasworld.numedges = 1;
    aasworld.edgeindexsize = aasworld.numfaces = aasworld.faceindexsize = aasworld.numareas = 1;
    aasworld.numareasettings = aasworld.reachabilitysize = aasworld.numnodes = aasworld.numportals = 1;
    aasworld.portalindexsize = aasworld.numclusters = 1;
    aasworld.bboxes = &bbox; aasworld.vertexes = &vertex; aasworld.planes = &plane;
    aasworld.edges = &edge; aasworld.edgeindex = &edgeindex; aasworld.faces = &face;
    aasworld.faceindex = &faceindex; aasworld.areas = &area; aasworld.areasettings = &settings;
    aasworld.reachability = &reach; aasworld.nodes = &node; aasworld.portals = &portal;
    aasworld.portalindex = &portalindex; aasworld.clusters = &cluster;
    AAS_SwapAASData();
    printf("%08x %08x ", (unsigned)bbox.presencetype, (unsigned)bbox.flags);
    for (int i=0;i<3;i++) printf("%08x ", FBIT(bbox.mins[i]));
    for (int i=0;i<3;i++) printf("%08x ", FBIT(bbox.maxs[i]));
    for (int i=0;i<3;i++) printf("%08x ", FBIT(vertex[i]));
    for (int i=0;i<3;i++) printf("%08x ", FBIT(plane.normal[i]));
    printf("%08x %08x %08x %08x %08x ", FBIT(plane.dist), (unsigned)plane.type, (unsigned)edge.v[0], (unsigned)edge.v[1], (unsigned)edgeindex);
    printf("%08x %08x %08x %08x %08x %08x %08x ", (unsigned)face.planenum, (unsigned)face.faceflags, (unsigned)face.numedges, (unsigned)face.firstedge, (unsigned)face.frontarea, (unsigned)face.backarea, (unsigned)faceindex);
    printf("%08x %08x %08x ", (unsigned)area.areanum, (unsigned)area.numfaces, (unsigned)area.firstface);
    for (int i=0;i<3;i++) printf("%08x ", FBIT(area.mins[i]));
    for (int i=0;i<3;i++) printf("%08x ", FBIT(area.maxs[i]));
    for (int i=0;i<3;i++) printf("%08x ", FBIT(area.center[i]));
    printf("%08x %08x %08x %08x %08x %08x %08x ", (unsigned)settings.contents, (unsigned)settings.areaflags, (unsigned)settings.presencetype, (unsigned)settings.cluster, (unsigned)settings.clusterareanum, (unsigned)settings.numreachableareas, (unsigned)settings.firstreachablearea);
    printf("%08x %08x %08x ", (unsigned)reach.areanum, (unsigned)reach.facenum, (unsigned)reach.edgenum);
    for (int i=0;i<3;i++) printf("%08x ", FBIT(reach.start[i]));
    for (int i=0;i<3;i++) printf("%08x ", FBIT(reach.end[i]));
    printf("%08x %04x ", (unsigned)reach.traveltype, (unsigned)reach.traveltime);
    printf("%08x %08x %08x %08x %08x %08x %08x %08x %08x %08x %08x %08x %08x\n", (unsigned)node.planenum, (unsigned)node.children[0], (unsigned)node.children[1], (unsigned)portal.areanum, (unsigned)portal.frontcluster, (unsigned)portal.backcluster, (unsigned)portal.clusterareanum[0], (unsigned)portal.clusterareanum[1], (unsigned)portalindex, (unsigned)cluster.numareas, (unsigned)cluster.numreachabilityareas, (unsigned)cluster.numportals, (unsigned)cluster.firstportal);
    return 0;
}
