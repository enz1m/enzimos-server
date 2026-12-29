/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "includes.h"
#include "smbd/smbd.h"
#include "libcli/security/security.h"
#include <dirent.h>
#include <pthread.h>
#include <stdatomic.h>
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

static uint64_t monotonic(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000U + t.tv_nsec;
}

/* Samba looks at one entry after the other, and hard disks take most of the
 * time to get to each of them. Once one had to come from a disk, threads look
 * at the next ones together, so that the kernel has them when Samba gets there.
 * They have the rights of the user who lists the folder. What they see is not
 * used. One of several files made in a row is enough, as the disks have those
 * in one place. */
#define HELPERS 16
#define NEIGHBOURS 16
#define TOGETHER 16384
#define FROM_DISK 1000000U
struct ahead {
    atomic_uint users;
    atomic_size_t next;
    atomic_bool stop;
    int fd;
    const DIR *dir;
    size_t count;
    struct { ino_t ino; char *name; } entries[TOGETHER];
    char text[];
};
static struct ahead *ahead;

static void leave_ahead(struct ahead *a)
{
    if (atomic_fetch_sub(&a->users, 1) != 1)
        return;
    close(a->fd);
    free(a);
}

static void *look_ahead(void *data)
{
    struct ahead *a = data;
    struct stat st;
    size_t i;
    while (!atomic_load(&a->stop) && (i = atomic_fetch_add(&a->next, 1)) < a->count)
        fstatat(a->fd, a->entries[i].name, &st, AT_SYMLINK_NOFOLLOW);
    leave_ahead(a);
    return NULL;
}

static int by_place(const void *a, const void *b)
{
    ino_t x = *(const ino_t *)a, y = *(const ino_t *)b;
    return (x > y) - (x < y);
}

static void stop_ahead(void)
{
    if (ahead == NULL)
        return;
    atomic_store(&ahead->stop, true);
    leave_ahead(ahead);
    ahead = NULL;
}

static bool looking_ahead(void)
{
    return ahead != NULL && atomic_load(&ahead->next) < ahead->count;
}

static void start_ahead(const struct names *names)
{
    size_t left = names->size - names->at, used = 0, entries;
    pthread_attr_t attr;
    sigset_t all, before;
    pthread_t thread;
    struct ahead *a;
    if (left == 0 || (a = malloc(sizeof(*a) + left)) == NULL)
        return;
    a->fd = fcntl(fsp_get_pathref_fd(names->fsp), F_DUPFD_CLOEXEC, 0);
    if (a->fd < 0) {
        free(a);
        return;
    }
    a->dir = names->dir;
    a->count = 0;
    for (size_t at = names->at; at < names->size && a->count < TOGETHER;) {
        const struct dirent *next = (const struct dirent *)(names->entries + at);
        size_t length = strlen(next->d_name) + 1;
        a->entries[a->count].ino = next->d_ino;
        a->entries[a->count++].name = memcpy(a->text + used, next->d_name, length);
        used += length;
        at += next->d_reclen;
    }
    qsort(a->entries, a->count, sizeof(a->entries[0]), by_place);
    entries = a->count;
    a->count = 1;
    for (size_t i = 1; i < entries; i++)
        if (a->entries[i].ino / NEIGHBOURS != a->entries[a->count - 1].ino / NEIGHBOURS)
            a->entries[a->count++] = a->entries[i];
    atomic_init(&a->next, 0);
    atomic_init(&a->stop, false);
    atomic_init(&a->users, 1);
    stop_ahead();
    ahead = a;
    /* Samba handles its signals on the main thread. */
    sigfillset(&all);
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    pthread_attr_setstacksize(&attr, 128 << 10);
    pthread_sigmask(SIG_BLOCK, &all, &before);
    for (size_t i = 0; i < MIN(HELPERS, a->count); i++) {
        atomic_fetch_add(&a->users, 1);
        if (pthread_create(&thread, &attr, look_ahead, a) != 0) {
            leave_ahead(a);
            break;
        }
    }
    pthread_sigmask(SIG_SETMASK, &before, NULL);
    pthread_attr_destroy(&attr);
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
    if (ahead != NULL && ahead->dir == dir)
        stop_ahead();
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
    uint64_t begun = listed && !looking_ahead() ? monotonic() : 0;
    int fd = SMB_VFS_NEXT_OPENAT(handle, dirfsp, name, fsp, how);
    if (begun != 0 && monotonic() - begun > FROM_DISK) {
        const struct names *names;
        int error = errno;
        for (names = open_folders; names != NULL && names->fsp != dirfsp; names = names->next)
            ;
        if (names != NULL)
            start_ahead(names);
        errno = error;
    }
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
