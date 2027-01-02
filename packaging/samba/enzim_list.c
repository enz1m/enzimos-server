/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "includes.h"
#include "smbd/smbd.h"
#include "libcli/security/security.h"
#include "leases.h"
#include <dirent.h>
#include <pthread.h>
#include <stdatomic.h>
#include <linux/magic.h>
#include <sys/vfs.h>
#include <sys/inotify.h>
#include <poll.h>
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
#define FIRST_NAMES 144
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
    /* A typical first reply needs about 140 names. Btrfs looks them up by
     * hash, so nearby inodes can still need separate directory blocks. */
    size_t first = MIN(a->count, FIRST_NAMES);
    qsort(a->entries + first, a->count - first, sizeof(a->entries[0]), by_place);
    entries = a->count;
    a->count = first;
    for (size_t i = first; i < entries; i++)
        if (i == first ||
            a->entries[i].ino / NEIGHBOURS != a->entries[a->count - 1].ino / NEIGHBOURS)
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

/* Computers often ask for files that a folder does not have, such as
 * desktop.ini, and Samba reads the whole folder each time in case the name is
 * there in other capitals. The hashes of the names from the last such look
 * answer that until the folder changes. */
#define KNOWN 8
#define MOST_NAMES 262144
struct known {
    const connection_struct *conn;
    dev_t dev;
    ino_t ino;
    struct timespec changed;
    size_t count, slots;
    uint32_t *hashes;
    int watch;
    uint32_t event;
    bool removed;
    char name[NAME_MAX + 1];
    off_t size;
};
static struct known known[KNOWN];
static unsigned oldest;
static int changes = -1;
static unsigned watches;

/* The folder that Samba is about to read for a name. */
static struct known wanted;
static struct known *rebuild;

/* The same for all names that Samba takes for equal, so also for some others:
 * one letter outside of ASCII counts like any other. */
static bool hash_name(const char *name, uint32_t *hash)
{
    uint32_t h = 2166136261U;
    while (*name) {
        size_t size = 1;
        unsigned char c = *name;
        if (c & 0x80) {
            if (next_codepoint(name, &size) == INVALID_CODEPOINT)
                return false;
            c = '?';
        } else if (c >= 'A' && c <= 'Z') {
            c += 'a' - 'A';
        }
        h = (h ^ c) * 16777619U;
        name += size;
    }
    *hash = h ? h : 1;
    return true;
}

/* Collisions can only send Samba back to its normal search. */
static uint32_t *slot(struct known *k, uint32_t hash)
{
    size_t i = hash & (k->slots - 1);
    while (k->hashes[i] && k->hashes[i] != hash)
        i = (i + 1) & (k->slots - 1);
    return &k->hashes[i];
}

static bool add_name(struct known *k, const char *name)
{
    uint32_t hash;
    if (k->count >= MOST_NAMES || !hash_name(name, &hash))
        return false;
    if (k->count * 2 >= k->slots) {
        size_t n = k->slots ? k->slots * 2 : 32;
        uint32_t *old = k->hashes, *table = calloc(n, sizeof(*table));
        if (table == NULL)
            return false;
        size_t used = k->slots;
        k->slots = n;
        k->hashes = table;
        for (size_t i = 0; i < used; i++)
            if (old[i])
                *slot(k, old[i]) = old[i];
        free(old);
    }
    *slot(k, hash) = hash;
    k->count++;
    return true;
}

static void forget(struct known *k)
{
    if (rebuild == k)
        rebuild = NULL;
    if (k->watch) {
        inotify_rm_watch(changes, k->watch);
        if (!--watches) {
            close(changes);
            changes = -1;
        }
    }
    free(k->hashes);
    *k = (struct known){0};
}

static bool same_folder(const struct known *k, const connection_struct *conn,
                        const struct stat *st)
{
    return k->conn == conn && k->dev == st->st_dev && k->ino == st->st_ino;
}

static bool unchanged(const struct known *k, const struct stat *st)
{
    return k->changed.tv_sec == st->st_ctim.tv_sec &&
           k->changed.tv_nsec == st->st_ctim.tv_nsec;
}

/* Some file systems give two changes in a row the same time, and a merged
 * folder does not show each change in its own time. */
static bool time_tells(int fd, const struct stat *st)
{
    struct timespec now;
    struct statfs fs;
    if (clock_gettime(CLOCK_REALTIME, &now) != 0 || now.tv_sec - st->st_ctim.tv_sec < 2 ||
        fstatfs(fd, &fs) != 0)
        return false;
    switch ((uint32_t)fs.f_type) {
    case BTRFS_SUPER_MAGIC:
    case XFS_SUPER_MAGIC:
    case EXT4_SUPER_MAGIC:
    case 0x2fc12fc1: /* ZFS */
        return true;
    }
    return false;
}

static int watch_path(const char *path)
{
    if (changes < 0)
        changes = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
    if (changes < 0)
        return 0;
    /* A second tree must not take over another tree's watch on the same inode. */
    int wd = inotify_add_watch(changes, path, IN_ONLYDIR | IN_MASK_CREATE | IN_CREATE |
                               IN_DELETE | IN_MOVE | IN_DELETE_SELF | IN_MOVE_SELF);
    if (wd < 0) {
        if (!watches) {
            close(changes);
            changes = -1;
        }
        return 0;
    }
    watches++;
    return wd;
}

static int watch_folder(int fd)
{
    struct statfs fs;
    char path[64];
    if (fstatfs(fd, &fs) || (uint32_t)fs.f_type != BTRFS_SUPER_MAGIC)
        return 0;
    snprintf(path, sizeof(path), "/proc/self/fd/%d", fd);
    return watch_path(path);
}

/* Both sides of a rename arrive on the same queue. Keep at most one
 * event per folder and make any loss of events invalidate every watch. */
static void collect_changes(void)
{
    char buf[4096] __attribute__((aligned(__alignof__(struct inotify_event))));
    if (changes < 0)
        return;
    ssize_t n = read(changes, buf, sizeof(buf));
    if (n < 0 && errno == EAGAIN)
        return;
    for (ssize_t at = 0; at < n;) {
        const struct inotify_event *e = (const struct inotify_event *)(buf + at);
        if (e->mask & IN_Q_OVERFLOW)
            goto lost;
        for (unsigned i = 0; i <= KNOWN; i++) {
            struct known *k = i == KNOWN ? &wanted : &known[i];
            if (k->watch != e->wd)
                continue;
            if (k->event || !e->len || e->len > sizeof(k->name)) {
                k->event = IN_Q_OVERFLOW;
            } else {
                k->event = e->mask;
                memcpy(k->name, e->name, e->len);
            }
        }
        at += sizeof(*e) + e->len;
    }
    struct pollfd p = { .fd = changes, .events = POLLIN };
    if (n > 0 && poll(&p, 1, 0) == 0)
        return;
lost:
    for (unsigned i = 0; i < KNOWN; i++)
        if (known[i].watch)
            known[i].event = IN_Q_OVERFLOW;
    if (wanted.watch)
        wanted.event = IN_Q_OVERFLOW;
}

/* A time stamp alone cannot separate two writers in the same clock tick.
 * Require exactly our operation, including the Btrfs directory size delta. */
static bool apply_change(struct known *k, const struct stat *st, const char *name, uint32_t event)
{
    bool leaving = event == IN_MOVED_FROM || event == IN_DELETE;
    off_t delta = 2 * (off_t)strlen(name);
    if (st->st_size != k->size + (leaving ? -delta : delta))
        return false;
    if (k->event != event || strcmp(k->name, name))
        return false;
    k->event = 0;
    /* A removed name may share its hash with a surviving alias. */
    if (leaving)
        k->removed = true;
    else if (!add_name(k, name))
        return false;
    k->changed = st->st_ctim;
    k->size = st->st_size;
    return true;
}

static void record_change(const files_struct *dir, const char *name, uint32_t event)
{
    struct stat st;
    int error = errno;
    collect_changes();
    if (watches && fstat(fsp_get_pathref_fd(dir), &st) == 0) {
        for (unsigned i = 0; i < KNOWN; i++) {
            struct known *k = &known[i];
            if (k->watch && same_folder(k, dir->conn, &st) && !apply_change(k, &st, name, event))
                forget(k);
        }
    }
    errno = error;
}

static void remember(const struct names *names)
{
    collect_changes();
    struct known *old = rebuild;
    rebuild = NULL;
    struct known k = old ? *old : wanted;
    k.hashes = NULL;
    k.count = k.slots = 0;
    k.removed = false;
    struct stat st;
    wanted = (struct known){0};
    if (k.conn == NULL || names->fsp->conn != k.conn ||
        fstat(fsp_get_pathref_fd(names->fsp), &st) != 0 || !same_folder(&k, k.conn, &st) ||
        !unchanged(&k, &st) || k.event)
        goto fail;
    off_t size = 0;
    for (size_t at = 0; at < names->size;) {
        const struct dirent *next = (const struct dirent *)(names->entries + at);
        if (strcmp(next->d_name, ".") && strcmp(next->d_name, ".."))
            size += 2 * (off_t)strlen(next->d_name);
        if (!add_name(&k, next->d_name))
            goto fail;
        at += next->d_reclen;
    }
    if (!k.count || (k.watch && (size != k.size || size != st.st_size)))
        goto fail;
    if (old) {
        free(old->hashes);
        *old = k;
        return;
    }
    for (unsigned i = 0; i < KNOWN; i++) {
        if (!known[i].conn) {
            oldest = i;
            break;
        }
    }
    forget(&known[oldest]);
    known[oldest] = k;
    oldest = (oldest + 1) % KNOWN;
    return;
fail:
    if (old)
        free(k.hashes);
    else
        forget(&k);
}

static NTSTATUS list_get_real_filename_at(vfs_handle_struct *handle,
                                          struct files_struct *dirfsp, const char *name,
                                          TALLOC_CTX *ctx, char **found)
{
    NTSTATUS status = SMB_VFS_NEXT_GET_REAL_FILENAME_AT(handle, dirfsp, name, ctx, found);
    int fd = fsp_get_pathref_fd(dirfsp);
    struct stat st;
    uint32_t hash;
    rebuild = NULL;
    forget(&wanted);
    collect_changes();
    if (!NT_STATUS_EQUAL(status, NT_STATUS_NOT_SUPPORTED) || dirfsp->fsp_name->twrp != 0 ||
        !hash_name(name, &hash) || fstat(fd, &st) != 0)
        return status;
    for (unsigned i = 0; i < KNOWN; i++) {
        struct known *k = &known[i];
        if (!same_folder(k, handle->conn, &st))
            continue;
        if (unchanged(k, &st) && k->size == st.st_size && !k->event) {
            if (faccessat(fd, "", R_OK, AT_EACCESS | AT_EMPTY_PATH) == 0) {
                if (!*slot(k, hash))
                    return NT_STATUS_OBJECT_NAME_NOT_FOUND;
                if (k->removed)
                    rebuild = k;
            }
            return status;
        }
        forget(k);
    }
    int watch = watch_folder(fd);
    if (watch || time_tells(fd, &st))
        wanted = (struct known){
            .conn = handle->conn, .dev = st.st_dev, .ino = st.st_ino, .changed = st.st_ctim,
            .watch = watch, .size = st.st_size};
    return status;
}

static void list_disconnect(vfs_handle_struct *handle)
{
    for (unsigned i = 0; i < KNOWN; i++)
        if (known[i].conn == handle->conn)
            forget(&known[i]);
    if (wanted.conn == handle->conn)
        forget(&wanted);
    SMB_VFS_NEXT_DISCONNECT(handle);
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
        /* Btrfs may have fixed the end of this directory before the watch began. */
        if (wanted.watch || rebuild)
            SMB_VFS_NEXT_REWINDDIR(handle, dir);
        if (read_names(handle, names)) {
            remember(names);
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
    if (fd >= 0 && (how->flags & O_CREAT))
        record_change(dirfsp, name->base_name, IN_CREATE);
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

static int list_rename(vfs_handle_struct *handle, files_struct *src, const struct smb_filename *a,
                       files_struct *dst, const struct smb_filename *b, const struct vfs_rename_how *how)
{
    int rc = SMB_VFS_NEXT_RENAMEAT(handle, src, a, dst, b, how);
    if (rc == 0) {
        record_change(src, a->base_name, IN_MOVED_FROM);
        record_change(dst, b->base_name, IN_MOVED_TO);
    }
    return rc;
}

static int list_unlink(vfs_handle_struct *handle, files_struct *dir,
                       const struct smb_filename *name, int flags)
{
    int rc = SMB_VFS_NEXT_UNLINKAT(handle, dir, name, flags);
    if (rc == 0)
        record_change(dir, name->base_name, IN_DELETE);
    return rc;
}

static struct vfs_fn_pointers list = {
    .unlinkat_fn = list_unlink,
    .renameat_fn = list_rename,
    .disconnect_fn = list_disconnect,
    .create_file_fn = lease_create_file,
    .durable_disconnect_fn = lease_durable_disconnect,
    .durable_reconnect_fn = lease_durable_reconnect,
    .fdopendir_fn = list_fdopendir,
    .readdir_fn = list_readdir,
    .rewind_dir_fn = list_rewinddir,
    .closedir_fn = list_closedir,
    .openat_fn = list_openat,
    .fstat_fn = list_fstat,
    .fstatat_fn = list_fstatat,
    .freaddir_attr_fn = list_freaddir_attr,
    .get_real_filename_at_fn = list_get_real_filename_at,
};

NTSTATUS samba_init_module(TALLOC_CTX *ctx)
{
    return smb_register_vfs(SMB_VFS_INTERFACE_VERSION, "enzim_list", &list);
}
