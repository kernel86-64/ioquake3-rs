#include "q_shared.h"
#include "qcommon.h"
#include <string.h>
#include <stdio.h>
int FS_PathCmp(const char *s1, const char *s2);
qboolean FS_IsExt(const char *filename, const char *ext, int namelen);
qboolean FS_IsDemoExt(const char *filename, int namelen);
void FS_ConvertPath(char *s);
void FS_SortFileList(char **filelist, int numfiles);
qboolean FS_idPak(char *pak, char *base, int numPaks);
qboolean FS_FileInPathExists(const char *testpath);

int ref_files_filename_compare(const char *s1, const char *s2) {
    return FS_FilenameCompare(s1, s2) ? 1 : 0;
}
int ref_files_path_cmp(const char *s1, const char *s2) {
    return FS_PathCmp(s1, s2);
}
int ref_files_is_ext(const char *filename, const char *ext, int namelen) {
    return FS_IsExt(filename, ext, namelen) ? 1 : 0;
}
void ref_files_convert_path(char *s) {
    FS_ConvertPath(s);
}
int ref_files_check_dir_traversal(const char *s) {
    return FS_CheckDirTraversal(s) ? 1 : 0;
}
int ref_files_invalid_game_dir(const char *s) {
    return FS_InvalidGameDir(s) ? 1 : 0;
}

#include <stdlib.h>
void ref_files_sort_list(const char *const *items, int count, char *out, int outcap, int *lengths) {
    char **list;
    int i, pos = 0;
    if (count <= 0) return;
    list = (char **)malloc((size_t)count * sizeof(char *));
    if (!list) return;
    for (i = 0; i < count; i++) list[i] = (char *)items[i];
    FS_SortFileList(list, count);
    for (i = 0; i < count; i++) {
        int len = (int)strlen(list[i]);
        lengths[i] = len;
        if (pos + len <= outcap) {
            memcpy(out + pos, list[i], (size_t)len);
            pos += len;
        }
    }
    free(list);
}

/* Definitions normally from common.c, isolated in the files reference archive. */
int demo_protocols[] = { 67, 66, 0 };
static cvar_t ref_com_protocol;
static cvar_t ref_com_legacyprotocol;
cvar_t *com_protocol = &ref_com_protocol;
cvar_t *com_legacyprotocol = &ref_com_legacyprotocol;
void ref_files_set_protocols(int p, int legacy) {
    ref_com_protocol.integer = p;
    ref_com_legacyprotocol.integer = legacy;
}
int ref_files_is_demo_ext(const char *filename, int namelen) {
    return FS_IsDemoExt(filename, namelen) ? 1 : 0;
}

int ref_files_id_pak(const char *pak, const char *base, int num_paks) {
    return FS_idPak((char *)pak, (char *)base, num_paks) ? 1 : 0;
}
FILE *Sys_FOpen(const char *ospath, const char *mode) { return fopen(ospath, mode); }
int ref_files_file_in_path_exists(const char *testpath) {
    return FS_FileInPathExists(testpath) ? 1 : 0;
}
