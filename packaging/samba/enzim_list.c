/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "includes.h"
#include "smbd/smbd.h"
#include "libcli/security/security.h"
#include <dirent.h>
#if SMB_VFS_INTERFACE_VERSION != 53
#error "enzim_list needs the Samba 4.25 VFS interface"
#endif

/* Samba leaves out what it can't look at, and ends a list early if it can't
 * read the names. A client that mirrors the folder then deletes its own
 * copies. Linux clients take even an error for the end of the list once the
 * first part has arrived. So all names are read before that, and an entry that
 * can't be looked at is listed with what its folder knows: name and type. */

/* The names in an open folder. */
struct names {
    struct names *prev, *next;
    DIR *dir;
    files_struct *fsp;
    char *entries;
    size_t size, room, at;
};
static struct names *open_folders;

/* The entry that was handed out last, its folder, and the file Samba opens
 * for it. */
static struct dirent *named;
static const files_struct *folder;
static const files_struct *entry;

static struct names *names_of(DIR *dir)
{
    struct names *names;
    named = NULL;
    entry = NULL;
    for (names = open_folders; names != NULL && names->dir != dir; names = names->next)
        ;
    return names;
}

static bool read_names(vfs_handle_struct *handle, struct names *names)
{
    struct dirent *next;
    while (errno = 0, (next = SMB_VFS_NEXT_READDIR(handle, names->fsp, names->dir)) != NULL) {
        if (names->room - names->size < next->d_reclen) {
            size_t room = 2 * names->room + 4096;
            char *entries = realloc(names->entries, room);
            if (entries == NULL)
                return false;
            names->entries = entries;
            names->room = room;
        }
        memcpy(names->entries + names->size, next, next->d_reclen);
        names->size += next->d_reclen;
    }
    return errno == 0;
}

static DIR *list_fdopendir(vfs_handle_struct *handle, files_struct *fsp,
                           const char *mask, uint32_t attributes)
{
    struct names *names;
    DIR *dir = SMB_VFS_NEXT_FDOPENDIR(handle, fsp, mask, attributes);
    int error;
    if (dir == NULL)
        return NULL;
    names = SMB_CALLOC_ARRAY(struct names, 1);
    if (names != NULL) {
        names->dir = dir;
        names->fsp = fsp;
        if (read_names(handle, names)) {
            DLIST_ADD(open_folders, names);
            return dir;
        }
    }
    error = names == NULL ? ENOMEM : errno;
    if (names != NULL)
        SAFE_FREE(names->entries);
    SAFE_FREE(names);
    /* Closing it also closes the folder's descriptor. */
    SMB_VFS_NEXT_CLOSEDIR(handle, dir);
    fsp_set_fd(fsp, -1);
    errno = error;
    return NULL;
}

static struct dirent *list_readdir(vfs_handle_struct *handle,
                                   files_struct *dirfsp, DIR *dir)
{
    struct names *names = names_of(dir);
    if (names == NULL || names->at == names->size)
        return NULL;
    named = (struct dirent *)(names->entries + names->at);
    names->at += named->d_reclen;
    folder = dirfsp;
    return named;
}

static void list_rewinddir(vfs_handle_struct *handle, DIR *dir)
{
    struct names *names = names_of(dir);
    struct names again = {0};
    SMB_VFS_NEXT_REWINDDIR(handle, dir);
    if (names == NULL)
        return;
    again.dir = dir;
    again.fsp = names->fsp;
    names->at = 0;
    /* If they can't be read any more, the old ones are the best there is. */
    if (!read_names(handle, &again)) {
        SAFE_FREE(again.entries);
        return;
    }
    SAFE_FREE(names->entries);
    names->entries = again.entries;
    names->size = again.size;
    names->room = again.room;
}

static int list_closedir(vfs_handle_struct *handle, DIR *dir)
{
    struct names *names = names_of(dir);
    if (names != NULL) {
        DLIST_REMOVE(open_folders, names);
        SAFE_FREE(names->entries);
        SAFE_FREE(names);
    }
    return SMB_VFS_NEXT_CLOSEDIR(handle, dir);
}

static int list_openat(vfs_handle_struct *handle, const files_struct *dirfsp,
                       const struct smb_filename *name, files_struct *fsp,
                       const struct vfs_open_how *how)
{
    /* Only the folder of a client's list has a dptr. */
    bool listed = dirfsp->dptr != NULL && fsp->fsp_flags.is_pathref && named != NULL &&
                  dirfsp == folder && strcmp(named->d_name, name->base_name) == 0;
    int fd = SMB_VFS_NEXT_OPENAT(handle, dirfsp, name, fsp, how);
    /* Samba opens the folder of a file this way. It reports every error but
     * EACCES as a missing path, and a client then deletes its own copy. */
    if (fd < 0 && (how->flags & O_PATH) && !fsp->fsp_flags.is_pathref) {
        switch (errno) {
        case ENOENT:
        case ENOTDIR:
        case ELOOP:
        case ENAMETOOLONG:
        case EINVAL:
        case ENOSYS:
            break;
        default:
            errno = EACCES;
        }
    }
    /* Samba goes on to look at it, except if there is none. */
    entry = listed && (fd >= 0 || errno != ENOENT) ? fsp : NULL;
    return fd;
}

/* Samba leaves out the entry if this fails. */
static int looked_at(int rc, SMB_STRUCT_STAT *st)
{
    entry = NULL;
    if (rc == 0)
        return rc;
    switch (errno) {
    case ENOENT:
    case ENOTDIR:
    case EACCES:
    case EPERM:
    case ELOOP:
        return rc;
    }
    /* A folder listed as a file would cost a client its copy. */
    if (named->d_type != DT_REG && named->d_type != DT_DIR)
        return rc;
    /* Not empty, or a client could copy the file without reading it. */
    *st = (SMB_STRUCT_STAT){
        .st_ex_mode = DTTOIF(named->d_type),
        .st_ex_dev = folder->fsp_name->st.st_ex_dev,
        .st_ex_ino = named->d_ino,
        .st_ex_nlink = 1,
        .st_ex_size = named->d_type == DT_REG,
    };
    return 0;
}

static int list_fstat(vfs_handle_struct *handle, files_struct *fsp,
                      SMB_STRUCT_STAT *st)
{
    int rc = SMB_VFS_NEXT_FSTAT(handle, fsp, st);
    return fsp == entry ? looked_at(rc, st) : rc;
}

static int list_fstatat(vfs_handle_struct *handle, const files_struct *dirfsp,
                        const struct smb_filename *name, SMB_STRUCT_STAT *st,
                        int flags)
{
    int rc = SMB_VFS_NEXT_FSTATAT(handle, dirfsp, name, st, flags);
    bool same = entry != NULL && dirfsp == folder &&
                strcmp(named->d_name, name->base_name) == 0;
    return same ? looked_at(rc, st) : rc;
}

/* Samba also leaves out a file whose data for Macs can't be read. A Mac takes
 * the usual fields for that data, so it gets what fruit has for a file without
 * any. */
static NTSTATUS list_freaddir_attr(vfs_handle_struct *handle, files_struct *fsp,
                                   TALLOC_CTX *ctx, struct readdir_attr_data **data)
{
    NTSTATUS status = SMB_VFS_NEXT_FREADDIR_ATTR(handle, fsp, ctx, data);
    if (NT_STATUS_IS_OK(status) || NT_STATUS_EQUAL(status, NT_STATUS_NOT_SUPPORTED))
        return status;
    *data = talloc_zero(ctx, struct readdir_attr_data);
    if (*data == NULL)
        return NT_STATUS_NOT_SUPPORTED;
    (*data)->type = RDATTR_AAPL;
    (*data)->attr_data.aapl.max_access = FILE_GENERIC_ALL;
    (*data)->attr_data.aapl.unix_mode = fsp->fsp_name->st.st_ex_mode;
    return NT_STATUS_OK;
}

static struct vfs_fn_pointers list = {
    .fdopendir_fn = list_fdopendir,
    .readdir_fn = list_readdir,
    .rewind_dir_fn = list_rewinddir,
    .closedir_fn = list_closedir,
    .openat_fn = list_openat,
    .fstat_fn = list_fstat,
    .fstatat_fn = list_fstatat,
    .freaddir_attr_fn = list_freaddir_attr,
};

NTSTATUS samba_init_module(TALLOC_CTX *ctx)
{
    return smb_register_vfs(SMB_VFS_INTERFACE_VERSION, "enzim_list", &list);
}
