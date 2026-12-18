#include <stdio.h>
#include <stdlib.h>
#include <math.h>
#include "../../../code/qcommon/q_shared.h"
#include "../../../code/game/bg_public.h"
#include "../../../code/game/bg_local.h"

gitem_t bg_itemlist[1];

void Com_Printf(const char *fmt, ...) { (void)fmt; }
void BG_AddPredictableEventToPlayerstate(int newEvent, int eventParm, playerState_t *ps) {
    ps->events[ps->eventSequence & (MAX_PS_EVENTS-1)] = newEvent;
    ps->eventParms[ps->eventSequence & (MAX_PS_EVENTS-1)] = eventParm;
    ps->eventSequence++;
}
void trap_SnapVector(float *v) { v[0]=nearbyintf(v[0]); v[1]=nearbyintf(v[1]); v[2]=nearbyintf(v[2]); }

static void nohit(trace_t *t, const vec3_t start, const vec3_t mins, const vec3_t maxs,
                  const vec3_t end, int pass, int mask) {
    (void)start; (void)mins; (void)maxs; (void)pass; (void)mask;
    memset(t, 0, sizeof(*t)); t->fraction=1.0f; VectorCopy(end,t->endpos); t->entityNum=ENTITYNUM_NONE;
}
static int dry(const vec3_t p, int pass) { (void)p; (void)pass; return 0; }
static int floor_mode;
static int wall_mode;
static int step_mode;
static int floor_hits, wall_hits, step_hits;
static void floor_trace(trace_t *t, const vec3_t start, const vec3_t mins, const vec3_t maxs,
                        const vec3_t end, int pass, int mask) {
    nohit(t,start,mins,maxs,end,pass,mask);
    if (!floor_mode) return;
    float a=start[2]+mins[2], b=end[2]+mins[2];
    if (a < 0.0f) { t->allsolid=qtrue; t->startsolid=qtrue; t->fraction=0.0f; VectorCopy(start,t->endpos); return; }
    if (b < 0.0f && b < a) {
        floor_hits++;
        t->fraction=a/(a-b); for(int i=0;i<3;i++) t->endpos[i]=start[i]+t->fraction*(end[i]-start[i]);
        t->plane.normal[2]=1.0f; t->plane.dist=0.0f; t->plane.type=PLANE_Z; t->entityNum=ENTITYNUM_WORLD;
    }
    if (wall_mode && start[0] < 16.0f && end[0] > 16.0f && end[0] > start[0]) {
        float fraction=(16.0f-start[0])/((end[0]-start[0]));
        if (fraction < t->fraction) { t->fraction=fraction; VectorCopy(start,t->endpos); t->endpos[0]=16.0f;
            wall_hits++;
            VectorClear(t->plane.normal); t->plane.normal[0]=-1.0f; t->plane.dist=-128.0f;
            t->plane.type=PLANE_X; t->entityNum=ENTITYNUM_WORLD; }
    }
    if (step_mode && start[2]+mins[2] < 8.0f && end[2]+mins[2] < 8.0f && start[0] < 16.0f && end[0] > 16.0f && end[0] > start[0]) {
        float fraction=16.0f-start[0]; fraction /= end[0]-start[0];
        if (fraction < t->fraction) { step_hits++; t->fraction=fraction; VectorCopy(start,t->endpos); t->endpos[0]=16.0f; VectorClear(t->plane.normal); t->plane.normal[0]=-1.0f; t->plane.dist=-16.0f; t->entityNum=ENTITYNUM_WORLD; }
    }
    if (step_mode && start[0] >= 16.0f && start[2]+mins[2] >= 8.0f && end[2]+mins[2] < 8.0f) {
        float fraction=(start[2]+mins[2]-8.0f)/(start[2]-end[2]);
        if (fraction < t->fraction) { step_hits++; t->fraction=fraction; for(int i=0;i<3;i++) t->endpos[i]=start[i]+fraction*(end[i]-start[i]); t->endpos[2]=8.0f-mins[2]; VectorClear(t->plane.normal); t->plane.normal[2]=1.0f; t->plane.dist=8.0f; t->plane.type=PLANE_Z; t->entityNum=ENTITYNUM_WORLD; }
    }
}

int main(void) {
  for (int mode=0; mode<9; ++mode) {
    playerState_t ps; pmove_t p;
    memset(&ps,0,sizeof(ps)); memset(&p,0,sizeof(p));
    ps.pm_type = mode==4 ? PM_NOCLIP : PM_NORMAL;
    ps.gravity=800; ps.speed=320; ps.groundEntityNum=ENTITYNUM_NONE; ps.clientNum=0; ps.stats[STAT_HEALTH]=100;
    ps.origin[2]=(mode==7 || mode==8)?24:64; ps.viewheight=DEFAULT_VIEWHEIGHT;
    if(mode==7 || mode==8) ps.groundEntityNum=ENTITYNUM_WORLD;
    floor_mode=mode==5 || mode==6 || mode==7 || mode==8; wall_mode=mode==6; step_mode=mode==7; p.ps=&ps; p.trace=floor_trace; p.pointcontents=dry; p.tracemask=MASK_PLAYERSOLID;
    p.pmove_msec=8; p.pmove_fixed=1;
    for (int f=1; f<=80; ++f) {
      p.cmd.serverTime=f*8; p.cmd.forwardmove= mode==0 || mode==1 || mode==5 || mode==6 || mode==7 ? 127 : (mode==3 ? 90 : 0);
      p.cmd.rightmove= mode==2 ? 80 : 0;
      p.cmd.upmove= mode==1 && f<35 ? 20 : (mode==2 && f<30 ? -20 : (mode==4 ? 40 : (mode==8 && f<20 ? 20 : 0)));
      Pmove(&p);
      printf("%d %d %.17g %.17g %.17g %.17g %.17g %.17g %d %d %d %d %d %d %d\n", mode,f,
        ps.origin[0],ps.origin[1],ps.origin[2],ps.velocity[0],ps.velocity[1],ps.velocity[2],
        ps.pm_flags,ps.groundEntityNum,ps.eventSequence,ps.events[0],ps.eventParms[0],ps.events[1],ps.eventParms[1]);
    }
  }
  fprintf(stderr,"floor_hits=%d wall_hits=%d step_hits=%d\n",floor_hits,wall_hits,step_hits);
  return 0;
}
