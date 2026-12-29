/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "includes.h"
#include "smbd/smbd.h"
#include "smbd/globals.h"
#include "leases.h"
#include <sys/inotify.h>

/* A client that has a read lease keeps what it read, because Samba promises to
 * tell it about every change. Samba only knows of changes by other clients. So
 * this watches such files and takes the leases back when a program on the
 * server changes one. */

/* Linux clients keep the size of a file from a list for a while. If they then
 * get a lease with a larger size, they fill the rest with zeros instead of
 * reading it. They don't without a lease. */
#define SETTLED 60

struct watch {
    struct watch *prev, *next;
    files_struct *fsp;
    int wd;
    bool changed, taken;
};
/* A client can have thousands of files open. */
#define LISTS 1024
static struct watch *watches[LISTS];
static int events = -1;

static struct watch **list(int wd)
{
    return &watches[(unsigned)wd % LISTS];
}

static bool changed_lately(const SMB_STRUCT_STAT *st)
{
    return llabs((long long)time(NULL) - st->st_ex_ctime.tv_sec) < SETTLED;
}

static void take_back(files_struct *fsp)
{
    /* As if somebody without a lease wrote to it. */
    int type = fsp->oplock_type;
    fsp->oplock_type = NO_OPLOCK;
    contend_level2_oplocks_begin(fsp, LEVEL2_CONTEND_WRITE);
    fsp->oplock_type = type;
}

static void look_at(int wd)
{
    files_struct *fsp = NULL;
    bool own = false;
    struct watch *w;
    for (w = *list(wd); w != NULL; w = w->next) {
        if (w->wd != wd)
            continue;
        w->changed = false;
        fsp = w->fsp;
        /* Its own client is the one who writes. */
        own |= fsp->fsp_flags.can_write && (fsp_lease_type(fsp) & SMB2_LEASE_WRITE);
    }
    if (own || fsp == NULL)
        return;
    for (w = *list(wd); w != NULL; w = w->next)
        w->taken |= w->wd == wd;
    take_back(fsp);
}

static void take_back_changed(void)
{
    char buffer[16384] __attribute__((aligned(__alignof__(struct inotify_event))));
    bool any = false, missed = false;
    ssize_t size;
    struct watch *w;
    while ((size = read(events, buffer, sizeof(buffer))) > 0) {
        const struct inotify_event *e;
        any = true;
        for (char *at = buffer; at < buffer + size; at += sizeof(*e) + e->len) {
            e = (const struct inotify_event *)at;
            missed |= (e->mask & IN_Q_OVERFLOW) != 0;
            for (w = *list(e->wd); w != NULL; w = w->next)
                w->changed |= w->wd == e->wd;
        }
    }
    for (unsigned i = 0; any && i < LISTS; i++)
        for (w = watches[i]; w != NULL; w = w->next)
            if (w->changed || missed)
                look_at(w->wd);
}

static void on_events(struct tevent_context *ev, struct tevent_fd *fde, uint16_t flags, void *data)
{
    take_back_changed();
}

static void forget_watch(void *data)
{
    struct watch *gone = data;
    DLIST_REMOVE(*list(gone->wd), gone);
    for (struct watch *w = *list(gone->wd); w != NULL; w = w->next)
        if (w->wd == gone->wd)
            return;
    inotify_rm_watch(events, gone->wd);
}

static struct watch *watch(vfs_handle_struct *handle, files_struct *fsp)
{
    struct watch *w;
    char path[32];
    int wd;
    if (events < 0) {
        int fd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
        if (fd < 0)
            return NULL;
        if (tevent_add_fd(handle->conn->sconn->ev_ctx, handle->conn->sconn, fd,
                          TEVENT_FD_READ, on_events, NULL) == NULL) {
            close(fd);
            return NULL;
        }
        events = fd;
    }
    snprintf(path, sizeof(path), "/proc/self/fd/%d", fsp_get_io_fd(fsp));
    wd = inotify_add_watch(events, path, IN_MODIFY);
    if (wd < 0)
        return NULL;
    w = VFS_ADD_FSP_EXTENSION(handle, fsp, struct watch, forget_watch);
    if (w == NULL)
        return NULL;
    w->fsp = fsp;
    w->wd = wd;
    DLIST_ADD(*list(wd), w);
    return w;
}

static bool same_time(const struct timespec *a, const struct timespec *b)
{
    return a->tv_sec == b->tv_sec && a->tv_nsec == b->tv_nsec;
}

/* Watches a file that was just opened with a lease. Takes the lease back if
 * that fails or the file changed since Samba looked at it. */
static void follow(vfs_handle_struct *handle, files_struct *fsp)
{
    const SMB_STRUCT_STAT *seen = &fsp->fsp_name->st;
    uint32_t lease = fsp_lease_type(fsp);
    struct stat now;
    struct watch *w;
    if (fsp->fsp_flags.is_directory || fsp->fsp_flags.is_pathref || fsp_get_io_fd(fsp) < 0 ||
        !(lease & SMB2_LEASE_READ))
        return;
    w = watch(handle, fsp);
    if (w != NULL && fstat(fsp_get_io_fd(fsp), &now) == 0 &&
        now.st_size == seen->st_ex_size &&
        /* Samba itself changes the times of a file it creates. */
        ((fsp->fsp_flags.can_write && (lease & SMB2_LEASE_WRITE)) ||
         (same_time(&now.st_ctim, &seen->st_ex_ctime) &&
          same_time(&now.st_mtim, &seen->st_ex_mtime))))
        return;
    if (w != NULL)
        w->taken = true;
    take_back(fsp);
}

/* A client that opens a file again without asking for a lease keeps the one it
 * has. Samba then forgets that anybody has one, and tells nobody of changes. */
static void remember_lease(files_struct *fsp)
{
    uint32_t access, share, leases, lease = fsp_lease_type(fsp);
    struct share_mode_lock *lock;
    if (lease == SMB2_LEASE_NONE ||
        (lock = get_existing_share_mode_lock(talloc_tos(), fsp->file_id)) == NULL)
        return;
    share_mode_flags_get(lock, &access, &share, &leases);
    share_mode_flags_set(lock, access, share, leases | lease, NULL);
    TALLOC_FREE(lock);
}

NTSTATUS lease_create_file(vfs_handle_struct *handle, struct smb_request *req,
                           files_struct *dirfsp, struct smb_filename *name,
                           uint32_t access, uint32_t share, uint32_t disposition,
                           uint32_t options, uint32_t attributes, uint32_t oplock,
                           const struct smb2_lease *lease, uint64_t allocation,
                           uint32_t private_flags, struct security_descriptor *sd,
                           struct ea_list *ea, files_struct **result, int *info,
                           const struct smb2_create_blobs *in, struct smb2_create_blobs *out)
{
    struct smb2_lease none;
    NTSTATUS status;
    if (VALID_STAT(name->st) && S_ISREG(name->st.st_ex_mode) && changed_lately(&name->st)) {
        if (lease != NULL) {
            none = *lease;
            none.lease_state = SMB2_LEASE_NONE;
            lease = &none;
        } else {
            oplock &= INTERNAL_OPEN_ONLY;
        }
    }
    status = SMB_VFS_NEXT_CREATE_FILE(handle, req, dirfsp, name, access, share, disposition,
                                      options, attributes, oplock, lease, allocation,
                                      private_flags, sd, ea, result, info, in, out);
    if (!NT_STATUS_IS_OK(status) || result == NULL || *result == NULL)
        return status;
    if (lease == &none)
        remember_lease(*result);
    follow(handle, *result);
    return status;
}

NTSTATUS lease_durable_disconnect(vfs_handle_struct *handle, files_struct *fsp,
                                  const DATA_BLOB old_cookie, TALLOC_CTX *mem_ctx,
                                  DATA_BLOB *new_cookie)
{
    const struct watch *w;
    /* Samba lets the client go on with its lease if the file is then as it is
     * now, so the client must know of every change until now. */
    if (events >= 0)
        take_back_changed();
    w = VFS_FETCH_FSP_EXTENSION(handle, fsp);
    if ((fsp_lease_type(fsp) & SMB2_LEASE_READ) && (w == NULL || w->taken))
        return NT_STATUS_NOT_SUPPORTED;
    return SMB_VFS_NEXT_DURABLE_DISCONNECT(handle, fsp, old_cookie, mem_ctx, new_cookie);
}

NTSTATUS lease_durable_reconnect(vfs_handle_struct *handle, struct smb_request *req,
                                 struct smbXsrv_open *op, const DATA_BLOB old_cookie,
                                 const struct smb2_lease *lease, TALLOC_CTX *mem_ctx,
                                 files_struct **result, DATA_BLOB *new_cookie)
{
    NTSTATUS status = SMB_VFS_NEXT_DURABLE_RECONNECT(handle, req, op, old_cookie, lease,
                                                     mem_ctx, result, new_cookie);
    if (NT_STATUS_IS_OK(status) && *result != NULL)
        follow(handle, *result);
    return status;
}
