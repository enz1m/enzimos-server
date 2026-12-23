/* Smart-only Samba VFS filter. No SMB dispatch or reply hooks. */
#include "includes.h"
#include "system/filesys.h"
#include "smbd/smbd.h"
#include "smbd/globals.h"
#include "lib/param/loadparm.h"
#include "auth.h"
#include "../libcli/security/security.h"
#include "lib/util/tevent_unix.h"
#include <sys/un.h>
#include <sys/mman.h>
#include <sys/ioctl.h>
#include <linux/btrfs.h>
#include <dirent.h>
#include <poll.h>
#include <stdatomic.h>
#if SMB_VFS_INTERFACE_VERSION != 53
#error Review Smart VFS coverage before updating Samba
#endif
static int smart_connect(void)
{
    struct sockaddr_un addr = {
        .sun_family = AF_UNIX,
        .sun_path = "/run/enzimos-server-system/smart/admit.sock"
    };
    struct timeval limit = { .tv_sec = 45 };
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    int rc;
    if (fd < 0) {
        return -1;
    }
    if (setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &limit, sizeof(limit)) ||
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &limit, sizeof(limit))) {
        close(fd);
        return -1;
    }
    /* Only the Unix socket connection is privileged. The SID and UID below
     * are always those of this request's authenticated session. */
    become_root();
    rc = connect(fd, (struct sockaddr *)&addr, sizeof(addr));
    unbecome_root();
    if (rc != 0) {
        close(fd);
        return -1;
    }
    return fd;
}

static char smart_exchange(int fd, const char *line)
{
    size_t n = strlen(line);
    char answer;
    if (send(fd, line, n, MSG_NOSIGNAL) != (ssize_t)n ||
        recv(fd, &answer, 1, 0) != 1) {
        return 0;
    }
    return answer;
}

/* This request's authenticated session, or NULL. */
static const struct auth_session_info *who(vfs_handle_struct *h, const char **folder)
{
    const struct auth_session_info *info = h->conn->session_info;
    *folder = lp_parm_const_string(SNUM(h->conn), "enzimos", "folder", NULL);
    if (!*folder || strlen(*folder) != 32 || strspn(*folder,"0123456789abcdef") != 32 ||
        !info || !info->unix_token || !info->security_token ||
        info->security_token->num_sids < 1 || info->unix_token->uid == 0 ||
        info->unix_token->uid != geteuid()) {
        errno = EACCES;
        return NULL;
    }
    return info;
}

static int ask(vfs_handle_struct *h, const char *kind, bool edit, size_t bytes)
{
    const char *folder;
    const struct auth_session_info *info = who(h, &folder);
    struct dom_sid_buf sid;
    char line[384];
    int fd, n;
    if (!info) return -1;
    n = snprintf(line, sizeof(line), "%s %s %"PRIu64" %ju %s 1 %u %zu\n",
                 kind, folder, h->conn->vuid, (uintmax_t)info->unix_token->uid,
                 dom_sid_str_buf(&info->security_token->sids[0], &sid),
                 edit ? 1u : 0u, bytes);
    if (n <= 0 || (size_t)n >= sizeof(line) || (fd = smart_connect()) < 0) {
        errno = EIO;
        return -1;
    }
    if (send(fd, line, n, MSG_NOSIGNAL) != n) {
        close(fd);
        errno = EIO;
        return -1;
    }
    return fd;
}

static int refused(char response)
{
    errno = response == 'F' ? ENOSPC : response == 'B' ? EBUSY :
            response == 'D' ? EACCES : EIO;
    return -1;
}

/* One edit that the service lets through alone, for when the pool is too
 * full to let anyone write ahead. */
static int admit(vfs_handle_struct *h, const char *kind, size_t bytes)
{
    char response = 0;
    int fd = ask(h, kind, true, bytes);
    if (fd < 0) return -1;
    if (recv(fd, &response, 1, 0) == 1 && response == 'A') return fd;
    close(fd);
    return refused(response);
}

/* Keep the reservation through the broker's filesystem barrier even on
 * partial or failed I/O. Samba owns reply delivery after this callback. */
static bool complete(int fd)
{
    char result = smart_exchange(fd, "DONE\n");
    close(fd);
    return result == 'V';
}

/* Written by the service and mapped read-only here. */
struct control {
    _Atomic uint64_t state, expiry, allowance;
};
enum { OPEN, PAUSED, WITHDRAWN };
/* Read by the service to find a quiet moment. */
struct usage {
    _Atomic uint64_t running;
};

/* Edits that one barrier confirms together. */
struct batch {
    uint64_t id, edits, steps;
};

struct waiter {
    struct waiter *prev, *next;
    struct permit *permit;
    struct tevent_req *req;
    const files_struct *file;
    uint64_t group;
    ssize_t count;
};

/* What this connection may do until the service says otherwise. Everything
 * here runs on Samba's main thread. */
struct permit {
    int fd;
    struct tevent_fd *event;
    const struct control *control;
    struct usage *usage;
    uid_t uid;
    struct dom_sid sid;
    /* `sent` waits for its answer, `next` takes the edits after it. */
    struct batch sent, next;
    /* The last group that was answered, and the last that is safe. */
    uint64_t done, safe;
    /* Groups that failed. A later success says nothing about them. */
    struct { uint64_t after, upto; } lost[8];
    unsigned losses;
    char answer;
    struct waiter *waiters;
};

static uint64_t monotonic(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000U + t.tv_nsec;
}

static uint64_t state(const struct permit *p)
{
    return atomic_load(&p->control->state);
}

static bool valid(const struct permit *p)
{
    return state(p) != WITHDRAWN && monotonic() < atomic_load(&p->control->expiry);
}

static void lose(struct permit *p, uint64_t upto)
{
    unsigned i = p->losses;
    /* Without room for another range, count what lies between as lost too. */
    if (i == ARRAY_SIZE(p->lost) || (i && p->lost[i - 1].upto >= p->safe)) i--;
    else p->lost[p->losses++].after = p->safe;
    p->lost[i].upto = upto;
}

static bool lost(const struct permit *p, uint64_t group)
{
    for (unsigned i = 0; i < p->losses; i++)
        if (group > p->lost[i].after && group <= p->lost[i].upto) return true;
    return false;
}

static void settle(struct permit *p, uint64_t upto, bool ok)
{
    struct waiter *w, *after;
    p->done = upto;
    if (ok) p->safe = upto;
    else lose(p, upto);
    for (w = p->waiters; w; w = after) {
        after = w->next;
        if (w->group > upto) continue;
        DLIST_REMOVE(p->waiters, w);
        w->permit = NULL;
        if (ok) tevent_req_done(w->req);
        else tevent_req_error(w->req, EIO);
    }
}

/* Nothing that was waiting for an answer may be reported as saved. */
static void drop(struct permit *p)
{
    if (p->fd < 0) return;
    TALLOC_FREE(p->event);
    close(p->fd);
    p->fd = -1;
    munmap(discard_const(p->control), sizeof(*p->control));
    munmap(p->usage, sizeof(*p->usage));
    p->answer = 0;
    p->sent = (struct batch){0};
    p->next = (struct batch){ .id = p->next.id + 1 };
    settle(p, p->next.id - 1, false);
}

static bool tell(struct permit *p, char kind)
{
    if (send(p->fd, &kind, 1, MSG_NOSIGNAL) == 1) return true;
    drop(p);
    return false;
}

static void confirm(struct permit *p)
{
    if (p->sent.edits || !p->next.edits || !tell(p, 'S')) return;
    p->sent = p->next;
    p->next = (struct batch){ .id = p->sent.id + 1 };
}

/* Take the answers that have arrived. Capitals answer a barrier. */
static void collect(struct permit *p)
{
    char answer;
    ssize_t n;
    while (p->fd >= 0) {
        n = recv(p->fd, &answer, 1, MSG_DONTWAIT);
        if (n < 0 && (errno == EAGAIN || errno == EINTR)) return;
        if (n != 1) {
            drop(p);
        } else if (answer == 'W') {
            /* Closing the socket tells the service that nothing runs here. */
            drop(p);
        } else if (answer == 'V' || answer == 'E') {
            struct batch g = p->sent;
            /* The permission may have ended while the disks were busy. */
            bool ok = answer == 'V' && valid(p);
            p->sent = (struct batch){0};
            atomic_fetch_sub(&p->usage->running, g.edits);
            settle(p, g.id, ok);
            confirm(p);
        } else {
            p->answer = answer;
        }
    }
}

static void arrived(struct tevent_context *ev, struct tevent_fd *fde, uint16_t flags, void *data)
{
    collect(talloc_get_type_abort(data, struct permit));
}

static void await(struct permit *p, int ms)
{
    struct pollfd f = { .fd = p->fd, .events = POLLIN };
    poll(&f, 1, ms);
    collect(p);
}

static void closed(void **data)
{
    struct permit *p = talloc_get_type_abort(*data, struct permit);
    drop(p);
    TALLOC_FREE(p);
    *data = NULL;
}

static bool map_pages(struct permit *p, const int *fds)
{
    void *control = mmap(NULL, sizeof(*p->control), PROT_READ, MAP_SHARED, fds[0], 0);
    void *usage = mmap(NULL, sizeof(*p->usage), PROT_READ | PROT_WRITE, MAP_SHARED, fds[1], 0);
    if (control != MAP_FAILED && usage != MAP_FAILED) {
        p->control = control;
        p->usage = usage;
        return true;
    }
    if (control != MAP_FAILED) munmap(control, sizeof(*p->control));
    if (usage != MAP_FAILED) munmap(usage, sizeof(*p->usage));
    return false;
}

static bool obtain(vfs_handle_struct *h, struct permit *p, const struct auth_session_info *info)
{
    char response = 0;
    int fds[2] = { -1, -1 };
    union { char data[CMSG_SPACE(sizeof(fds))]; struct cmsghdr align; } control = {0};
    struct iovec iov = { .iov_base = &response, .iov_len = 1 };
    struct msghdr msg = { .msg_iov = &iov, .msg_iovlen = 1,
        .msg_control = control.data, .msg_controllen = sizeof(control.data) };
    struct cmsghdr *c;
    int fd = ask(h, "SPL", false, 0);
    bool ok;
    if (fd < 0) return false;
    if (recvmsg(fd, &msg, MSG_CMSG_CLOEXEC) != 1 || response != 'A' ||
        !(c = CMSG_FIRSTHDR(&msg)) || c->cmsg_type != SCM_RIGHTS ||
        c->cmsg_len != CMSG_LEN(sizeof(fds))) {
        close(fd);
        refused(response == 'A' ? 0 : response);
        return false;
    }
    memcpy(fds, CMSG_DATA(c), sizeof(fds));
    ok = map_pages(p, fds);
    close(fds[0]);
    close(fds[1]);
    if (!ok) {
        close(fd);
        errno = EIO;
        return false;
    }
    p->fd = fd;
    p->uid = info->unix_token->uid;
    sid_copy(&p->sid, &info->security_token->sids[0]);
    p->event = tevent_add_fd(h->conn->sconn->ev_ctx, p, fd, TEVENT_FD_READ, arrived, p);
    if (!p->event) {
        drop(p);
        errno = EIO;
        return false;
    }
    return true;
}

/* Wait for an answer to a question that only this thread can have asked. */
static char question(struct permit *p)
{
    uint64_t limit = monotonic() + 45000000000U;
    p->answer = 0;
    if (!tell(p, 'M')) return 0;
    while (p->fd >= 0 && !p->answer && monotonic() < limit) await(p, 1000);
    if (p->fd >= 0 && !p->answer) drop(p);
    return p->answer;
}

/* The permit of this session, renewed or replaced if it ended. */
static struct permit *current(vfs_handle_struct *h)
{
    const char *folder;
    const struct auth_session_info *info = who(h, &folder);
    struct permit *p = h->data;
    if (!info) return NULL;
    if (!p) {
        p = talloc_zero(NULL, struct permit);
        if (!p) { errno = ENOMEM; return NULL; }
        p->fd = -1;
        p->next.id = 1;
        SMB_VFS_HANDLE_SET_DATA(h, p, closed, struct permit, return NULL);
    }
    if (p->fd >= 0 && (state(p) == WITHDRAWN || p->uid != info->unix_token->uid ||
                       !dom_sid_equal(&p->sid, &info->security_token->sids[0])))
        drop(p);
    if (p->fd < 0 && !obtain(h, p, info)) return NULL;
    if (!valid(p)) {
        question(p);
        if (p->fd < 0 || !valid(p)) { errno = EIO; return NULL; }
    }
    return p;
}

/* Below the time after which clients give up on a server. */
#define PAUSE 15000000000U

/* Room that one edit may take: three steps for what every edit changes and
 * one for each 128 KiB. The service counts in the same steps. */
static uint64_t steps(size_t bytes)
{
    return 3 + (bytes + (128U << 10) - 1) / (128U << 10);
}

/* `turn` is the connection of an edit that goes alone, or -1. */
struct edit {
    struct permit *permit;
    int turn;
};

static bool begin_as(vfs_handle_struct *h, struct edit *e, const char *kind, size_t bytes)
{
    uint64_t need = steps(bytes), limit = monotonic() + PAUSE;
    bool asked = false;
    e->turn = -1;
    for (;;) {
        struct permit *p = e->permit = current(h);
        if (!p) return false;
        /* Count first and look second. The service sets the state first and
         * looks at the count second, so one of the two always notices. */
        atomic_fetch_add(&p->usage->running, 1);
        uint64_t now = state(p);
        if (now == OPEN && valid(p) &&
            p->sent.steps + p->next.steps + need <= atomic_load(&p->control->allowance)) {
            p->next.edits++;
            p->next.steps += need;
            return true;
        }
        atomic_fetch_sub(&p->usage->running, 1);
        if (now != OPEN) {
            if (monotonic() > limit) { errno = EBUSY; return false; }
            await(p, 2);
        } else if (p->sent.edits || p->next.steps) {
            if (!p->next.edits && p->next.steps) {
                /* Only new files wait for a barrier. Ask for one. */
                atomic_fetch_add(&p->usage->running, 1);
                p->next.edits++;
            }
            confirm(p);
            await(p, 1000);
        } else if (asked || question(p) == 'T') {
            e->turn = admit(h, kind, bytes);
            return e->turn >= 0;
        } else {
            asked = true;
        }
    }
}

static bool begin(vfs_handle_struct *h, struct edit *e, size_t bytes)
{
    return begin_as(h, e, bytes ? "SPW" : "SP1", bytes);
}

static bool saved(struct permit *p, uint64_t group)
{
    uint64_t limit = monotonic() + 45000000000U;
    confirm(p);
    while (p->done < group) {
        if (monotonic() > limit) drop(p);
        else await(p, 1000);
    }
    return !lost(p, group);
}

/* Everything edited so far is on the disks and may be reported as saved. */
static bool finish(struct edit *e)
{
    int error = errno;
    bool ok = e->turn >= 0 ? complete(e->turn) : saved(e->permit, e->permit->next.id);
    errno = ok ? error : EIO;
    return ok;
}

#define GUARDED(size, call) do { \
    struct edit e; \
    if (!begin(h, &e, size)) return -1; \
    ssize_t result = (call); \
    return finish(&e) ? result : -1; \
} while (0)

/* The edit is over, but a later barrier confirms what it did, if anything. */
static void postpone(struct edit *e, bool changed)
{
    struct permit *p = e->permit;
    p->next.edits--;
    if (!changed) p->next.steps -= steps(0);
    atomic_fetch_sub(&p->usage->running, 1);
}

/* Confirm what has not been yet. A new permit starts without knowing what the
 * one before it lost. */
static bool barrier(vfs_handle_struct *h)
{
    const struct permit *p = h->data;
    uint64_t sent = p->sent.id, next = p->next.id;
    struct edit e;
    if (!begin(h, &e, 0) || !finish(&e)) return false;
    if (!lost(p, sent) && !lost(p, next)) return true;
    errno = EIO;
    return false;
}

/* A file that did not exist has no contents to lose, so its first save
 * confirms it as well. One that stays empty is confirmed here, when it is
 * flushed or closed. */
static bool exists_safely(vfs_handle_struct *h, files_struct *f)
{
    const uint64_t *made = VFS_FETCH_FSP_EXTENSION(h, f);
    const struct permit *p = h->data;
    if (!made) return true;
    if (!lost(p, *made)) return *made <= p->safe || barrier(h);
    errno = EIO;
    return false;
}

static int smart_openat(vfs_handle_struct *h, const files_struct *dir,
        const struct smb_filename *name, files_struct *fsp, const struct vfs_open_how *how)
{
    if (!(how->flags & (O_CREAT | O_TRUNC | O_WRONLY | O_RDWR)))
        return SMB_VFS_NEXT_OPENAT(h, dir, name, fsp, how);
    bool made = (how->flags & O_CREAT) && (how->flags & O_EXCL);
    bool same = !(how->flags & (O_CREAT | O_TRUNC));
    struct edit e;
    if (!begin(h, &e, (how->flags & O_TRUNC) ? (128U << 10) : 0)) return -1;
    int fd = SMB_VFS_NEXT_OPENAT(h, dir, name, fsp, how);
    if (e.turn < 0 && (same || fd < 0)) {
        postpone(&e, false);
        return fd;
    }
    if (e.turn < 0 && made && fd >= 0) {
        uint64_t *group = VFS_ADD_FSP_EXTENSION(h, fsp, uint64_t, NULL);
        if (group) {
            *group = e.permit->next.id;
            postpone(&e, true);
            return fd;
        }
    }
    if (finish(&e)) return fd;
    if (fd >= 0) close(fd);
    errno = EIO;
    return -1;
}
static int smart_close(vfs_handle_struct *h, files_struct *f)
{
    bool ok = exists_safely(h, f);
    int error = errno, result = SMB_VFS_NEXT_CLOSE(h, f);
    if (ok) return result;
    errno = error;
    return -1;
}
static ssize_t smart_pwrite(vfs_handle_struct *h, files_struct *f, const void *buf, size_t n, off_t off)
{
    GUARDED(n, SMB_VFS_NEXT_PWRITE(h, f, buf, n, off));
}
static ssize_t smart_pread(vfs_handle_struct *h, files_struct *f, void *buf, size_t n, off_t off)
{
    return current(h) ? SMB_VFS_NEXT_PREAD(h, f, buf, n, off) : -1;
}
/* The share root is a dedicated Btrfs subvolume (inode 256). Count from
 * the actual parent descriptor, after admission, never from a client path.
 * Only directories count against the traversal limit. */
static int parent_depth(const files_struct *dir)
{
    int fd = openat(fsp_get_pathref_fd(dir), ".", O_PATH | O_DIRECTORY | O_CLOEXEC);
    for (int depth = 0; fd >= 0 && depth <= 128; depth++) {
        struct stat st;
        if (fstat(fd, &st) < 0) break;
        if (st.st_ino == 256) {
            close(fd);
            return depth;
        }
        int next = openat(fd, "..", O_PATH | O_DIRECTORY | O_CLOEXEC);
        close(fd);
        fd = next;
    }
    if (fd >= 0) close(fd);
    return -1;
}

static bool fits_tree(int parent, const char *name, int depth)
{
    struct stat st;
    if (strchr(name, '/') || fstatat(parent, name, &st, AT_SYMLINK_NOFOLLOW)) return false;
    if (!S_ISDIR(st.st_mode)) return true;
    if (depth > 128 || st.st_ino == 256) return false;
    int fd = openat(parent, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) return false;
    DIR *dir = fdopendir(fd);
    if (!dir) { close(fd); return false; }
    bool ok = false;
    for (;;) {
        errno = 0;
        struct dirent *entry = readdir(dir);
        if (!entry) { ok = errno == 0; break; }
        if (!strcmp(entry->d_name, ".") || !strcmp(entry->d_name, "..")) continue;
        if (!fits_tree(fd, entry->d_name, depth + 1)) break;
    }
    closedir(dir);
    return ok;
}

static int checked_mkdir(vfs_handle_struct *h, files_struct *dir,
        const struct smb_filename *name, mode_t mode)
{
    int depth = parent_depth(dir);
    if (depth < 0 || depth >= 128 || strchr(name->base_name, '/')) {
        errno = ENAMETOOLONG;
        return -1;
    }
    return SMB_VFS_NEXT_MKDIRAT(h, dir, name, mode);
}
static int checked_rename(vfs_handle_struct *h, files_struct *src, const struct smb_filename *a,
        files_struct *dst, const struct smb_filename *b, const struct vfs_rename_how *how)
{
    int depth = parent_depth(dst);
    if (depth < 0 || strchr(b->base_name, '/') ||
        !fits_tree(fsp_get_pathref_fd(src), a->base_name, depth + 1)) {
        errno = ENAMETOOLONG;
        return -1;
    }
    return SMB_VFS_NEXT_RENAMEAT(h, src, a, dst, b, how);
}

static int smart_mkdir(vfs_handle_struct *h, files_struct *dir, const struct smb_filename *name, mode_t mode)
{
    GUARDED(0, checked_mkdir(h, dir, name, mode));
}
static int smart_rename(vfs_handle_struct *h, files_struct *src, const struct smb_filename *a,
        files_struct *dst, const struct smb_filename *b, const struct vfs_rename_how *how)
{
    const struct permit *p = h->data;
    /* The new name must never point to a file that is not safe itself. */
    if (p && (p->sent.edits || p->next.steps) && !barrier(h)) return -1;
    GUARDED(0, checked_rename(h, src, a, dst, b, how));
}
static int smart_unlink(vfs_handle_struct *h, files_struct *dir, const struct smb_filename *name, int flags)
{
    struct edit e;
    if (!begin_as(h, &e, "SPD", 0)) return -1;
    int result = SMB_VFS_NEXT_UNLINKAT(h, dir, name, flags);
    return finish(&e) ? result : -1;
}
static int smart_truncate(vfs_handle_struct *h, files_struct *f, off_t size)
{
    /* Charge a full compression cluster even for a one-byte tail. */
    GUARDED(128U << 10, SMB_VFS_NEXT_FTRUNCATE(h, f, size));
}
static int smart_times(vfs_handle_struct *h, files_struct *f, struct smb_file_time *ft)
{
    GUARDED(0, SMB_VFS_NEXT_FNTIMES(h, f, ft));
}
/* Smart shares do not store DOS attributes. Consume archive metadata here
 * so Samba cannot fall back to translating the owning group's permissions
 * into the mask for named users. A read-only request would change access. */
static NTSTATUS smart_dos_attributes(vfs_handle_struct *h, files_struct *f, uint32_t attrs)
{
    if (attrs & FILE_ATTRIBUTE_READONLY) return NT_STATUS_ACCESS_DENIED;
    return NT_STATUS_OK;
}

/* Only the grant service may change the managed ACL or its mask. */
static int smart_chmod(vfs_handle_struct *h, files_struct *f, mode_t mode)
{
    errno = EPERM;
    return -1;
}

/* No unmetered preallocation, socket splice or server-side copy. */
static int no_allocate(vfs_handle_struct *h, files_struct *f, uint32_t mode, off_t offset, off_t len)
{
    errno = EOPNOTSUPP;
    return -1;
}
static ssize_t no_recvfile(vfs_handle_struct *h, int from, files_struct *f, off_t off, size_t n)
{
    errno = EOPNOTSUPP;
    return -1;
}
struct rejected { int unused; };
static struct tevent_req *no_copy(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, uint32_t code, DATA_BLOB *token,
        off_t src, files_struct *dst, off_t off, off_t n)
{
    struct rejected *state;
    struct tevent_req *req = tevent_req_create(mem, &state, struct rejected);
    if (!req) return NULL;
    tevent_req_done(req);
    return tevent_req_post(req, ev);
}
static NTSTATUS no_copy_recv(vfs_handle_struct *h, struct tevent_req *req, off_t *copied)
{
    *copied = 0;
    tevent_req_received(req);
    return NT_STATUS_NOT_SUPPORTED;
}

static int waiter_gone(struct waiter *w)
{
    if (w->permit) DLIST_REMOVE(w->permit->waiters, w);
    return 0;
}

static struct waiter *wait_for(TALLOC_CTX *mem, struct tevent_context *ev)
{
    struct waiter *w;
    struct tevent_req *req = tevent_req_create(mem, &w, struct waiter);
    if (!req) return NULL;
    w->req = req;
    /* An answer can be collected in the middle of another request. */
    tevent_req_defer_callback(req, ev);
    return w;
}

static void join(struct waiter *w, struct permit *p, uint64_t group, const files_struct *f)
{
    w->file = f;
    w->permit = p;
    w->group = group;
    DLIST_ADD_END(p->waiters, w);
    talloc_set_destructor(w, waiter_gone);
}

static struct tevent_req *posted(struct waiter *w, struct tevent_context *ev, bool ok)
{
    if (ok) tevent_req_done(w->req);
    else tevent_req_error(w->req, errno);
    return tevent_req_post(w->req, ev);
}

/* The write is over once it is safe on the disks. While one barrier runs,
 * later writes gather and share the next. */
static struct tevent_req *write_send(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, files_struct *f, const void *buf, size_t n, off_t off)
{
    struct edit e;
    struct waiter *w = wait_for(mem, ev);
    if (!w) return NULL;
    if (!begin(h, &e, n)) return posted(w, ev, false);
    w->count = SMB_VFS_NEXT_PWRITE(h, f, buf, n, off);
    if (w->count < 0 || e.turn >= 0) return posted(w, ev, finish(&e) && w->count >= 0);
    join(w, e.permit, e.permit->next.id, f);
    confirm(e.permit);
    return w->req;
}
static ssize_t write_recv(struct tevent_req *req, struct vfs_aio_state *aio)
{
    struct waiter *w = tevent_req_data(req, struct waiter);
    ssize_t count = w->count;
    if (tevent_req_is_unix_error(req, &aio->error)) count = -1;
    tevent_req_received(req);
    return count;
}

/* Every finished edit is already safe, so only wait for this file's running
 * writes. */
static struct tevent_req *sync_send(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, files_struct *f)
{
    struct permit *p = h->data;
    struct waiter *running, *w = wait_for(mem, ev);
    uint64_t group = 0;
    if (!w) return NULL;
    for (running = p ? p->waiters : NULL; running; running = running->next)
        if (running->file == f) group = running->group;
    if (!group) return posted(w, ev, exists_safely(h, f));
    if (ev == h->conn->sconn->ev_ctx) {
        join(w, p, group, f);
        return w->req;
    }
    /* Nobody else would look at the service's socket. */
    errno = EIO;
    return posted(w, ev, saved(p, group));
}
static int sync_recv(struct tevent_req *req, struct vfs_aio_state *aio)
{
    return write_recv(req, aio) < 0 ? -1 : 0;
}

/* Reads run on Samba's worker threads. What a permit allowed when the read
 * began must still hold when its data leaves. */
struct reading {
    const struct permit *permit;
    struct vfs_aio_state aio;
    ssize_t count;
};
static void read_done(struct tevent_req *done)
{
    struct tevent_req *req = tevent_req_callback_data(done, struct tevent_req);
    struct reading *r = tevent_req_data(req, struct reading);
    r->count = SMB_VFS_PREAD_RECV(done, &r->aio);
    TALLOC_FREE(done);
    if (r->count >= 0 && (r->permit->fd < 0 || !valid(r->permit))) {
        r->count = -1;
        r->aio.error = EIO;
    }
    tevent_req_done(req);
}
static struct tevent_req *read_send(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, files_struct *f, void *buf, size_t n, off_t off)
{
    struct reading *r;
    struct tevent_req *next, *req = tevent_req_create(mem, &r, struct reading);
    if (!req) return NULL;
    r->permit = current(h);
    if (!r->permit) {
        r->count = -1;
        r->aio.error = errno;
        tevent_req_done(req);
        return tevent_req_post(req, ev);
    }
    next = SMB_VFS_NEXT_PREAD_SEND(r, ev, h, f, buf, n, off);
    if (tevent_req_nomem(next, req)) return tevent_req_post(req, ev);
    tevent_req_set_callback(next, read_done, req);
    return req;
}
static ssize_t read_recv(struct tevent_req *req, struct vfs_aio_state *aio)
{
    struct reading *r = tevent_req_data(req, struct reading);
    ssize_t count = r->count;
    if (tevent_req_is_unix_error(req, &aio->error)) count = -1;
    else *aio = r->aio;
    tevent_req_received(req);
    return count;
}

/* A counter of the quota that keeps the last disk space free of files. */
static bool quota_value(const uint8_t *u, const char *key, uint64_t *value)
{
    char path[128], text[32] = {0};
    ssize_t n;
    int fd;
    snprintf(path, sizeof(path), "/sys/fs/btrfs/%02x%02x%02x%02x-%02x%02x-%02x%02x-%02x%02x-"
             "%02x%02x%02x%02x%02x%02x/qgroups/1_1/%s", u[0], u[1], u[2], u[3], u[4], u[5], u[6],
             u[7], u[8], u[9], u[10], u[11], u[12], u[13], u[14], u[15], key);
    fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    n = read(fd, text, sizeof(text) - 1);
    close(fd);
    return n > 0 && sscanf(text, "%" SCNu64, value) == 1;
}
static uint64_t smart_disk_free(vfs_handle_struct *h, files_struct *f, uint64_t *bsize,
                                uint64_t *dfree, uint64_t *dsize)
{
    uint64_t result = SMB_VFS_NEXT_DISK_FREE(h, f, bsize, dfree, dsize);
    uint64_t limit, used, reserved, left, flags;
    struct btrfs_ioctl_fs_info_args info = {0};
    char path[64];
    int fd, rc;
    if (result == (uint64_t)-1 || *bsize == 0) return result;
    snprintf(path, sizeof(path), "/proc/self/fd/%d", fsp_get_pathref_fd(f));
    fd = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) return result;
    rc = ioctl(fd, BTRFS_IOC_FS_INFO, &info);
    close(fd);
    if (rc != 0 || !quota_value(info.fsid, "limit_flags", &flags) ||
        !(flags & BTRFS_QGROUP_LIMIT_MAX_RFER) ||
        !quota_value(info.fsid, "max_referenced", &limit) ||
        !quota_value(info.fsid, "referenced", &used) ||
        !quota_value(info.fsid, "rsv_data", &reserved)) return result;
    used += reserved;
    left = limit > used ? limit - used : 0;
    *dfree = MIN(*dfree, left / *bsize);
    return MIN(result, left / 1024);
}

/* Grant changes belong exclusively to the service. Refuse alternate
 * names, ACL updates and extended attributes on the SMB edit path. */
#define UNSUPPORTED(name, ...) static int name(__VA_ARGS__) { errno = EOPNOTSUPP; return -1; }
UNSUPPORTED(no_link, vfs_handle_struct *h, files_struct *a, const struct smb_filename *src,
            files_struct *b, const struct smb_filename *dest, int flags)
UNSUPPORTED(no_symlink, vfs_handle_struct *h, const struct smb_filename *src,
            files_struct *dir, const struct smb_filename *dest)
UNSUPPORTED(no_node, vfs_handle_struct *h, files_struct *dir, const struct smb_filename *name,
            mode_t mode, SMB_DEV_T dev)
UNSUPPORTED(no_setxattr, vfs_handle_struct *h, files_struct *f, const char *name,
            const void *data, size_t size, int flags)
UNSUPPORTED(no_removexattr, vfs_handle_struct *h, files_struct *f, const char *name)
UNSUPPORTED(no_chown, vfs_handle_struct *h, files_struct *f, uid_t uid, gid_t gid)
UNSUPPORTED(no_lchown, vfs_handle_struct *h, const struct smb_filename *name, uid_t uid, gid_t gid)
UNSUPPORTED(no_acl, vfs_handle_struct *h, files_struct *f, SMB_ACL_TYPE_T type, SMB_ACL_T acl)
UNSUPPORTED(no_delete_acl, vfs_handle_struct *h, files_struct *f)
static NTSTATUS no_nt_acl(vfs_handle_struct *h, files_struct *f, uint32_t mask,
                          const struct security_descriptor *sd)
{
    return NT_STATUS_ACCESS_DENIED;
}

static struct vfs_fn_pointers smart = {
    .pwrite_send_fn = write_send, .pwrite_recv_fn = write_recv,
    .fsync_send_fn = sync_send, .fsync_recv_fn = sync_recv,
    .pread_send_fn = read_send, .pread_recv_fn = read_recv,
    .linkat_fn = no_link, .symlinkat_fn = no_symlink, .mknodat_fn = no_node,
    .fsetxattr_fn = no_setxattr, .fremovexattr_fn = no_removexattr,
    .fset_dos_attributes_fn = smart_dos_attributes,
    .fchown_fn = no_chown, .lchown_fn = no_lchown, .fset_nt_acl_fn = no_nt_acl,
    .sys_acl_set_fd_fn = no_acl, .sys_acl_delete_def_fd_fn = no_delete_acl,
    .openat_fn = smart_openat, .close_fn = smart_close, .pwrite_fn = smart_pwrite, .pread_fn = smart_pread,
    .mkdirat_fn = smart_mkdir, .renameat_fn = smart_rename, .unlinkat_fn = smart_unlink,
    .ftruncate_fn = smart_truncate, .fntimes_fn = smart_times, .fchmod_fn = smart_chmod,
    .disk_free_fn = smart_disk_free,
    .fallocate_fn = no_allocate, .recvfile_fn = no_recvfile,
    .offload_write_send_fn = no_copy, .offload_write_recv_fn = no_copy_recv,
};
NTSTATUS samba_init_module(TALLOC_CTX *ctx)
{
    return smb_register_vfs(SMB_VFS_INTERFACE_VERSION, "enzim_smart", &smart);
}
