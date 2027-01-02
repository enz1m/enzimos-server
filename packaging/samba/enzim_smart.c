/* SPDX-License-Identifier: GPL-3.0-or-later */
/* Smart-only Samba VFS filter. No SMB dispatch or reply hooks. */
#include "includes.h"
#include "system/filesys.h"
#include "smbd/smbd.h"
#include "smbd/globals.h"
#include "lib/param/loadparm.h"
#include "auth.h"
#include "../libcli/security/security.h"
#include "lib/util/tevent_unix.h"
#include "ahead.h"
#include "copy_names.h"
#include <sys/un.h>
#include <sys/file.h>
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

static uint64_t monotonic(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000U + t.tv_nsec;
}

/* How long one request may keep the main thread, which reads what all users
 * of a client send. Clients reconnect after about 15 seconds without that. */
#define WAIT 8000000000U

/* Whether the service waits for Samba to close a share, or to put out the
 * people who may no longer use it. */
static bool closing(void)
{
    struct dirent *e;
    bool found = false;
    DIR *d;
    become_root();
    d = opendir("/run/enzimos-server-system/smart");
    unbecome_root();
    while (d && !found && (e = readdir(d))) {
        const char *end = strrchr(e->d_name, '.');
        found = end && (!strcmp(end, ".closing") || !strcmp(end, ".people"));
    }
    if (d) closedir(d);
    return found;
}

/* When a request last waited that long for the service in vain. While the
 * service waits for this thread to close a share, the next ones hardly wait
 * for a second then, or it would take a WAIT for each of them. */
static uint64_t late;

static uint64_t shorter(uint64_t until)
{
    uint64_t now = monotonic();
    return late && now - late < 1000000000U && closing()
        ? MIN(until, now + 100000000U) : until;
}

/* A wait until `end` brought nothing. One that was shortened does not count. */
static void gave_up(uint64_t end, uint64_t until)
{
    if (end == until && monotonic() >= until) late = monotonic();
}

/* False if nothing came before `until`. */
static bool ready(int fd, uint64_t until)
{
    struct pollfd f = { .fd = fd, .events = POLLIN };
    for (;;) {
        uint64_t now = monotonic();
        int n = poll(&f, 1, now < until ? (until - now) / 1000000 + 1 : 0);
        if (n > 0) return true;
        if (n == 0 || errno != EINTR) return false;
    }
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

static bool over_now(int fd)
{
    return send(fd, "DONE\n", 5, MSG_NOSIGNAL) == 5;
}

/* Written by the service and mapped read-only here. */
struct control {
    _Atomic uint64_t state, expiry, allowance;
    /* Not 0 if a file may go to the disks alone. Then the service answers K. */
    _Atomic uint64_t lone;
    /* Live export mount, edit grant and the pool and area IDs. */
    _Atomic uint64_t mount, edit, home[9];
};
enum { OPEN, PAUSED, WITHDRAWN, CHECKING };
/* Read by the service to find a quiet moment. */
struct usage {
    _Atomic uint64_t running;
};

/* Edits that one barrier confirms together. `waiting` requests are not over
 * before that. `data` says that the contents of files are among them. */
struct batch {
    uint64_t id, waiting, steps, since;
    bool data;
};

/* The first unconfirmed and the last batch that changed an open file. */
enum age { ABSENT, BRAND_NEW, NEW_DIRECTORY, OLDER };
struct changes {
    uint64_t from, upto;
    /* When the handle was first seen here. */
    uint64_t born;
    /* The age of the file when it was first written through this handle. */
    enum age age;
    /* `replaces` if it was made so soon after an older file went that it may
     * take its place. */
    bool flushed, created, replaces, confirmed;
};

struct waiter {
    struct waiter *prev, *next;
    struct permit *permit;
    struct tevent_req *req;
    struct changes changed;
    struct changes *marker;
    uint64_t group;
    /* Set if only this file goes to the disks. Then `group` counts the
     * questions, or is 0 while the disks are still busy. */
    files_struct *file;
    /* The last group that was safe before that. */
    uint64_t safe;
};

/* A write that waits for room, or runs on one of Samba's worker threads. The
 * main thread answers everybody and must not wait for the disks. */
struct writing {
    struct writing *prev, *next;
    struct permit *permit;
    vfs_handle_struct *handle;
    struct tevent_context *ev;
    struct tevent_req *req;
    files_struct *f;
    const void *buf;
    size_t n;
    off_t off;
    uint64_t life, since, told;
    struct vfs_aio_state aio;
    ssize_t count;
    /* The connection of a write that goes alone. */
    struct tevent_fd *turn;
    int fd;
    bool running, ended;
};

/* What this connection may do until the service says otherwise. Everything
 * here runs on Samba's main thread. */
struct permit {
    vfs_handle_struct *handle;
    struct permit *other;
    struct resume {
        files_struct *file;
        uint8_t key[24];
    } keys[16];
    unsigned next_key;
    bool direct_only;
    int fd;
    /* The request for a permit that has no answer yet, or -1. It keeps its
     * place in the line, however often somebody looks for the answer. */
    int wish;
    struct tevent_fd *wished;
    /* The answer that ended it, and when it came. */
    char verdict;
    uint64_t judged;
    struct tevent_fd *event;
    struct tevent_timer *timer;
    const struct control *control;
    struct usage *usage;
    struct activity *pool;
    uid_t uid;
    struct dom_sid sid;
    /* `sent` waits for its answer, `next` takes the edits after it. */
    struct batch sent, next;
    /* The last group that was answered, and the last that is safe. */
    uint64_t done, safe;
    /* Groups that failed. A later success says nothing about them. */
    struct { uint64_t after, upto; } lost[8];
    unsigned losses;
    /* Since when saved contents may not be on the disks without any batch
     * that says so, or 0. */
    uint64_t loose;
    /* When `sent` was. */
    uint64_t asked;
    /* When an older file was last renamed or deleted here. */
    uint64_t moved;
    /* The last group with a new file that got its name soon after that, or with
     * its contents. It may take the place of the older one. Groups become safe
     * in order, and once one failed, nothing is answered early any more. */
    uint64_t replaced;
    /* The last group with a flush that was answered before it was safe, and
     * when such a group failed. */
    uint64_t early, hurt;
    /* Every flush that was answered before this is safe or `hurt`. */
    uint64_t covered;
    char answer;
    /* The question was sent and has no answer yet. */
    bool asking;
    /* The permit ends once no write runs. */
    bool ending;
    /* Counts the permits, as a write can outlive the one it began with. */
    uint64_t life;
    /* Steps of the writes that run. They join a batch when they are over,
     * because a barrier sent before that need not cover them. */
    uint64_t flying;
    struct writing *queue, *running, *alone;
    struct tevent_timer *retry, *withdrawal;
    uint64_t withdraw_by;
    struct waiter *waiters, *files;
    /* Questions whether the disks were well, and answers to them. */
    uint64_t checks, checked;
    /* The filesystem of the share, and the mount it was read from. */
    uint8_t fsid[16];
    dev_t dev;
};
/* One for each share that this client edits. */
static struct permit *permits;

static uint64_t state(const struct permit *p)
{
    return atomic_load(&p->control->state);
}

static bool valid(const struct permit *p)
{
    return state(p) != WITHDRAWN && monotonic() < atomic_load(&p->control->expiry);
}

static void lose(struct permit *p, uint64_t after, uint64_t upto)
{
    unsigned i = p->losses;
    /* Without room for another range, count what lies between as lost too. */
    if (i == ARRAY_SIZE(p->lost) || (i && p->lost[i - 1].upto >= after)) {
        i--;
        after = MIN(after, p->lost[i].after);
        upto = MAX(upto, p->lost[i].upto);
    } else {
        p->losses++;
    }
    p->lost[i].after = after;
    p->lost[i].upto = upto;
}

static bool lost(const struct permit *p, const struct changes *c)
{
    for (unsigned i = 0; p && i < p->losses; i++)
        if (c->upto > p->lost[i].after && c->from <= p->lost[i].upto) return true;
    return false;
}

/* The service closes the folder for everyone if an edit it let through never
 * ends. So one that nobody waits for any more still ends, with nothing done if
 * it had not begun. */
struct left {
    struct permit *permit;
    uint64_t group;
    int fd;
};
static void left_over(struct tevent_context *ev, struct tevent_fd *fde, uint16_t flags, void *data)
{
    struct left *l = data;
    struct permit *p;
    char response = 0;
    bool any = recv(l->fd, &response, 1, 0) == 1;
    if (any && response == 'A' && over_now(l->fd)) return;
    /* A later flush or close has to tell. */
    for (p = permits; p && p != l->permit; p = p->other);
    if (p && l->group && response != 'V') lose(p, l->group - 1, l->group);
    TALLOC_FREE(l);
}
static void leave(vfs_handle_struct *h, int fd, struct permit *p, uint64_t group)
{
    struct tevent_context *ev = h->conn->sconn->ev_ctx;
    struct left *l = talloc(h->conn->sconn, struct left);
    struct tevent_fd *fde = l ? tevent_add_fd(ev, l, fd, TEVENT_FD_READ, left_over, l) : NULL;
    if (!fde) {
        TALLOC_FREE(l);
        close(fd);
        return;
    }
    *l = (struct left){ .permit = p, .group = group, .fd = fd };
    tevent_fd_set_auto_close(fde);
}

/* One edit that the service lets through alone, for when the pool is too
 * full to let anyone write ahead. */
static int admit(vfs_handle_struct *h, const char *kind, size_t bytes, uint64_t until)
{
    char response = 0;
    int fd = ask(h, kind, true, bytes);
    if (fd < 0) return -1;
    if (!ready(fd, until)) {
        leave(h, fd, NULL, 0);
        errno = EBUSY;
        return -1;
    }
    if (recv(fd, &response, 1, 0) == 1 && response == 'A') return fd;
    close(fd);
    return refused(response);
}

/* An answer can be read late, and says nothing about what came after the
 * question was `asked`. */
static void tighten(struct permit *p, uint64_t asked)
{
    if (p->loose <= asked) p->loose = 0;
}

static void settle(struct permit *p, uint64_t upto, bool ok)
{
    struct waiter *w, *after;
    p->done = upto;
    if (!ok && p->early > p->safe) p->hurt = monotonic();
    if (ok) p->safe = upto;
    else lose(p, p->safe, upto);
    for (w = p->waiters; w; w = after) {
        after = w->next;
        if (w->group > upto) continue;
        DLIST_REMOVE(p->waiters, w);
        w->permit = NULL;
        if (w->marker && !tevent_req_is_in_progress(w->req)) continue;
        if (ok && !lost(p, &w->changed)) tevent_req_done(w->req);
        else tevent_req_error(w->req, EIO);
    }
}

static void changed(const struct permit *p, struct changes *c);

/* Linux reports an error of the disks only once. So a later flush of the same
 * contents must not count, even through a handle that did not write them. */
static void unsaved(struct permit *p, struct waiter *w)
{
    struct connection_struct *conn = w->file->conn;
    for (files_struct *g = file_find_di_first(conn->sconn, w->file->file_id, true); g;
         g = file_find_di_next(g, true)) {
        struct changes *c = g->conn == conn ? VFS_FETCH_FSP_EXTENSION(p->handle, g) : NULL;
        if (c) changed(p, c);
    }
    lose(p, w->safe, p->next.id);
}

static void settle_files(struct permit *p, uint64_t upto, bool ok)
{
    struct waiter *w, *after;
    p->checked = upto;
    for (w = p->files; w; w = after) {
        after = w->next;
        if (!w->group || w->group > upto) continue;
        /* Without a permit, the batches tell what was lost. */
        if (!ok && p->fd >= 0) unsaved(p, w);
        DLIST_REMOVE(p->files, w);
        w->permit = NULL;
        if (ok && !lost(p, &w->changed)) tevent_req_done(w->req);
        else tevent_req_error(w->req, EIO);
    }
}

/* Unless everything is `safe`, nothing that was waiting for an answer may be
 * reported as saved. */
static void push(struct permit *p);
static void retry(struct tevent_context *ev, struct tevent_timer *te, struct timeval t, void *data)
{
    struct permit *p = talloc_get_type_abort(data, struct permit);
    p->retry = NULL;
    push(p);
}

/* Look at the writes that wait, but not in the middle of another request. */
static void poke(struct permit *p, unsigned ms)
{
    if (!ms) TALLOC_FREE(p->retry);
    if (p->queue && !p->retry)
        p->retry = tevent_add_timer(p->handle->conn->sconn->ev_ctx, p,
            tevent_timeval_current_ofs(0, ms * 1000), retry, p);
}

static void drop(struct permit *p, bool safe)
{
    if (p->fd < 0) return;
    TALLOC_FREE(p->event);
    TALLOC_FREE(p->withdrawal);
    p->withdraw_by = 0;
    TALLOC_FREE(p->timer);
    safe &= !p->flying;
    p->life++;
    memset(p->keys, 0, sizeof(p->keys));
    close(p->fd);
    p->fd = -1;
    munmap(discard_const(p->control), sizeof(*p->control));
    munmap(p->usage, sizeof(*p->usage));
    p->usage = NULL;
    p->control = NULL;
    p->answer = 0;
    p->asking = p->ending = false;
    if (safe) p->loose = 0;
    else if (p->sent.data || p->next.data || p->flying) p->loose = monotonic();
    p->flying = 0;
    bool empty = !p->sent.steps && !p->next.steps;
    p->sent = (struct batch){0};
    p->next = (struct batch){ .id = p->next.id + 1 };
    settle(p, p->next.id - 1, safe || empty);
    settle_files(p, p->checks, safe);
    poke(p, 0);
}

static bool tell(struct permit *p, char kind)
{
    if (send(p->fd, &kind, 1, MSG_NOSIGNAL) == 1) return true;
    drop(p, false);
    return false;
}

/* The service gives more room to those whose batches are large, and keeps the
 * batches small while somebody waits for one. */
static void confirm(struct permit *p)
{
    if (p->fd < 0 || p->sent.steps || !p->next.steps) return;
    bool large = p->queue || p->next.steps * 2 >= atomic_load(&p->control->allowance);
    if (!tell(p, p->next.waiting ? 'F' : large ? 'L' : 'S')) return;
    p->asked = monotonic();
    p->sent = p->next;
    p->next = (struct batch){ .id = p->sent.id + 1 };
}

/* What nobody waits for is confirmed after this. */
#define DELAY 2000000000U

/* Early enough that edits seldom have to wait for room. */
static bool due(const struct permit *p)
{
    return p->next.steps &&
           (p->next.waiting || p->next.steps * 2 >= atomic_load(&p->control->allowance) ||
            monotonic() - p->next.since >= DELAY);
}

static void overdue(struct tevent_context *ev, struct tevent_timer *te, struct timeval t, void *data);

static void schedule(struct permit *p)
{
    if (due(p)) {
        confirm(p);
    } else if (!p->timer && p->next.steps) {
        uint64_t past = monotonic() - p->next.since;
        uint64_t left = past < DELAY ? (DELAY - past) / 1000 + 1 : 1;
        p->timer = tevent_add_timer(p->handle->conn->sconn->ev_ctx, p,
            tevent_timeval_current_ofs(left / 1000000, left % 1000000), overdue, p);
        if (!p->timer) confirm(p);
    }
}

static void overdue(struct tevent_context *ev, struct tevent_timer *te, struct timeval t, void *data)
{
    struct permit *p = talloc_get_type_abort(data, struct permit);
    p->timer = NULL;
    if (p->fd >= 0) schedule(p);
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
            drop(p, false);
        } else if (answer == 'W' || answer == 'C') {
            /* Closing the socket tells the service that nothing runs here.
             * It says C once everything edited so far is on the disks. */
            if (p->flying) p->ending = true;
            else drop(p, answer == 'C');
        } else if (answer == 'V' || answer == 'E') {
            struct batch g = p->sent;
            /* The permission may have ended while the disks were busy. */
            bool ok = answer == 'V' && valid(p);
            p->sent = (struct batch){0};
            p->covered = p->asked;
            if (ok) tighten(p, p->asked);
            else if (g.data) p->loose = monotonic();
            settle(p, g.id, ok);
            schedule(p);
        } else if (answer == 'K' || answer == 'N') {
            settle_files(p, p->checked + 1, answer == 'K' && valid(p));
        } else {
            p->answer = answer;
            p->asking = false;
        }
        poke(p, 0);
    }
}

static void arrived(struct tevent_context *ev, struct tevent_fd *fde, uint16_t flags, void *data)
{
    collect(talloc_get_type_abort(data, struct permit));
}

static void await(struct permit *p, int ms, uint64_t until)
{
    struct pollfd f = { .fd = p->fd, .events = POLLIN };
    if (p->fd < 0) return;
    uint64_t now = monotonic();
    int left = now < until ? (until - now) / 1000000 : 0;
    poll(&f, 1, MIN(ms, left));
    collect(p);
}

static void forget(struct permit *p)
{
    TALLOC_FREE(p->wished);
    if (p->wish >= 0) close(p->wish);
    p->wish = -1;
}

static void closed(void **data)
{
    struct permit **at, *p = talloc_get_type_abort(*data, struct permit);
    struct writing *w;
    for (at = &permits; *at != p; at = &(*at)->other);
    *at = p->other;
    *data = NULL;
    /* Samba leaves writes behind only when it exits. The service must not see
     * the socket closed before that. */
    if (p->flying) {
        TALLOC_FREE(p->event);
        TALLOC_FREE(p->timer);
        TALLOC_FREE(p->wished);
        TALLOC_FREE(p->withdrawal);
        TALLOC_FREE(p->retry);
        return;
    }
    drop(p, false);
    forget(p);
    while ((w = p->queue)) {
        DLIST_REMOVE(p->queue, w);
        w->permit = NULL;
        tevent_req_error(w->req, EIO);
    }
    if (p->alone) p->alone->permit = NULL;
    for (struct waiter *f = p->files; f; f = f->next) f->permit = NULL;
    TALLOC_FREE(p);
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

/* Take the answer that has arrived. */
static bool granted(struct permit *p)
{
    char response = 0;
    int fds[2] = { -1, -1 };
    union { char data[CMSG_SPACE(sizeof(fds))]; struct cmsghdr align; } control = {0};
    struct iovec iov = { .iov_base = &response, .iov_len = 1 };
    struct msghdr msg = { .msg_iov = &iov, .msg_iovlen = 1,
        .msg_control = control.data, .msg_controllen = sizeof(control.data) };
    struct cmsghdr *c;
    bool ok;
    ssize_t n = recvmsg(p->wish, &msg, MSG_CMSG_CLOEXEC | MSG_DONTWAIT);
    if (n < 0 && (errno == EAGAIN || errno == EINTR)) {
        errno = EBUSY;
        return false;
    }
    if (n != 1 || response != 'A' || !(c = CMSG_FIRSTHDR(&msg)) ||
        c->cmsg_type != SCM_RIGHTS || c->cmsg_len != CMSG_LEN(sizeof(fds))) {
        forget(p);
        refused(n != 1 || response == 'A' ? 0 : response);
        return false;
    }
    memcpy(fds, CMSG_DATA(c), sizeof(fds));
    ok = map_pages(p, fds);
    close(fds[0]);
    close(fds[1]);
    if (!ok) {
        forget(p);
        errno = EIO;
        return false;
    }
    TALLOC_FREE(p->wished);
    p->fd = p->wish;
    p->wish = -1;
    p->event = tevent_add_fd(p->handle->conn->sconn->ev_ctx, p, p->fd, TEVENT_FD_READ, arrived, p);
    if (!p->event) {
        drop(p, false);
        errno = EIO;
        return false;
    }
    return true;
}

static void answered(struct tevent_context *ev, struct tevent_fd *fde, uint16_t flags, void *data)
{
    struct permit *p = talloc_get_type_abort(data, struct permit);
    if (!granted(p) && p->wish < 0 && errno == EACCES) {
        p->verdict = 'D';
        p->judged = monotonic();
    }
    poke(p, 0);
}

/* EBUSY while there is no answer. The next call goes on waiting for it. */
static bool obtain(vfs_handle_struct *h, struct permit *p,
                   const struct auth_session_info *info, uint64_t until)
{
    const struct dom_sid *sid = &info->security_token->sids[0];
    char verdict = p->verdict;
    bool same = p->uid == info->unix_token->uid && dom_sid_equal(&p->sid, sid);
    p->verdict = 0;
    if (same && verdict && monotonic() - p->judged < 3000000000U) {
        refused(verdict);
        return false;
    }
    if (!same) forget(p);
    if (p->wish < 0) {
        p->wish = ask(h, "SPL", false, 0);
        if (p->wish < 0) return false;
        p->uid = info->unix_token->uid;
        sid_copy(&p->sid, sid);
        p->wished = tevent_add_fd(h->conn->sconn->ev_ctx, p, p->wish, TEVENT_FD_READ, answered, p);
        if (!p->wished) {
            forget(p);
            errno = ENOMEM;
            return false;
        }
    }
    if (ready(p->wish, until)) return granted(p);
    errno = EBUSY;
    return false;
}

/* Ask for room. Returns 0 without an answer in time. */
static char question(struct permit *p, uint64_t until)
{
    char answer;
    p->answer = 0;
    if (!p->asking && !tell(p, 'M')) return 0;
    p->asking = true;
    while (p->fd >= 0 && !p->answer && monotonic() < until) await(p, 1000, until);
    answer = p->answer;
    p->answer = 0;
    return answer;
}

/* What this module keeps for a share, with or without a permit. */
static struct permit *own(vfs_handle_struct *h)
{
    struct permit *p = h->data;
    if (p) {
        if (!p->pool) {
            become_root();
            p->pool = ahead_pool(h->conn->connectpath);
            unbecome_root();
        }
        return p;
    }
    p = talloc_zero(NULL, struct permit);
    if (!p) { errno = ENOMEM; return NULL; }
    p->fd = p->wish = -1;
    p->next.id = 1;
    p->handle = h;
    become_root();
    p->pool = ahead_pool(h->conn->connectpath);
    unbecome_root();
    p->other = permits;
    permits = p;
    SMB_VFS_HANDLE_SET_DATA(h, p, closed, struct permit, return NULL);
    return p;
}

/* A helper can still hold its duplicate after Samba removes the handle
 * from smbstatus. Release this lock only after the duplicate is closed. */
int ahead_drain(const files_struct *file)
{
    const char *id = lp_parm_const_string(SNUM(file->conn), "enzimos", "folder", "");
    char path[128];
    if (strlen(id) != 32 || strspn(id, "0123456789abcdef") != 32) return -1;
    snprintf(path, sizeof(path), "/run/enzimos-server-system/smart/%s.reading", id);
    become_root();
    int fd = open(path, O_RDONLY|O_CREAT|O_CLOEXEC|O_NOFOLLOW, 0600);
    unbecome_root();
    if (fd >= 0 && flock(fd, LOCK_SH|LOCK_NB)) { close(fd); return -1; }
    return fd;
}

static void saving_hint(vfs_handle_struct *h, TALLOC_CTX *request)
{
    int error = errno;
    struct permit *p = own(h);
    if (p) {
        if (request) ahead_pending(p->pool, request);
        else ahead_save(p->pool);
    }
    errno = error;
}

static void withdrawal_expired(struct tevent_context *ev, struct tevent_timer *te,
                               struct timeval t, void *data)
{
    struct permit *p = talloc_get_type_abort(data, struct permit);
    p->withdrawal = NULL;
    collect(p);
    if (p->flying) p->ending = true;
    else drop(p, false);
}

/* The permit of this session, renewed or replaced if it ended. */
static struct permit *current(vfs_handle_struct *h, uint64_t until)
{
    const char *folder;
    const struct auth_session_info *info = who(h, &folder);
    struct permit *p = info ? own(h) : NULL;
    if (!p) return NULL;
    /* The service publishes WITHDRAWN before sending C or W. A deferred
     * open must leave time for that answer without restarting the grace period. */
    bool withdrawn = p->fd >= 0 && state(p) == WITHDRAWN;
    if (withdrawn && (p->sent.steps || p->next.steps)) {
        if (!p->withdraw_by) p->withdraw_by = monotonic() + 1000000000U;
        uint64_t end = MIN(until, p->withdraw_by);
        do {
            await(p, 100, end);
        } while (p->fd >= 0 && !p->ending && monotonic() < end);
        uint64_t now = monotonic();
        if (p->fd >= 0 && now < p->withdraw_by) {
            if (!p->withdrawal)
                p->withdrawal = tevent_add_timer(h->conn->sconn->ev_ctx, p,
                    tevent_timeval_current_ofs(0, (p->withdraw_by - now) / 1000),
                    withdrawal_expired, p);
            errno = EBUSY;
            return NULL;
        }
    }
    if (p->fd >= 0 && (withdrawn || p->uid != info->unix_token->uid ||
                       !dom_sid_equal(&p->sid, &info->security_token->sids[0]))) {
        /* The service relies on nothing running once the socket is closed. */
        if (p->flying) { errno = EBUSY; return NULL; }
        drop(p, false);
    }
    if (p->fd < 0 && !obtain(h, p, info, until)) return NULL;
    if (!valid(p)) {
        question(p, until);
        if (p->fd < 0 || !valid(p)) { errno = EBUSY; return NULL; }
    }
    return p;
}

static struct permit *current_soon(vfs_handle_struct *h)
{
    uint64_t until = monotonic() + WAIT, end = shorter(until);
    struct permit *p = current(h, end);
    if (!p) gave_up(end, until);
    return p;
}

/* How long a write may wait in the queue. */
#define PATIENCE 120000000000U

/* Room that one edit may take: three steps for what every edit changes and
 * one for each 128 KiB. The service counts in the same steps. */
static uint64_t steps(size_t bytes)
{
    return 3 + (bytes + (128U << 10) - 1) / (128U << 10);
}

/* What writes on the worker threads may take. The rest is for the edits that
 * have to happen on the main thread. */
static uint64_t ahead(uint64_t allowance)
{
    return allowance - allowance / 8;
}

/* `turn` is the connection of an edit that goes alone, or -1. */
struct edit {
    struct permit *permit;
    uint64_t steps, until;
    int turn;
};

static bool begin_as(vfs_handle_struct *h, struct edit *e, const char *kind,
                     size_t bytes, uint64_t until)
{
    /* Without a kind it only finds out whether an edit could begin. */
    uint64_t need = steps(bytes), end = shorter(until);
    bool asked = false;
    e->turn = -1;
    e->steps = need;
    e->until = until;
    for (;;) {
        struct permit *p = e->permit = current(h, end);
        if (!p) { gave_up(end, until); return false; }
        if (kind) ahead_save(p->pool);
        /* Count first and look second. The service sets the state first and
         * looks at the count second, so one of the two always notices. */
        atomic_fetch_add(&p->usage->running, 1);
        uint64_t now = state(p), allowance = atomic_load(&p->control->allowance);
        /* The writes that run end on this thread, so never wait for them. */
        uint64_t flying = MIN(p->flying, ahead(allowance));
        /* Only this thread can count them as over, so a pause cannot have
         * begun before it is done here, and would wait for it in vain. */
        bool open = now == OPEN || (now == PAUSED && p->flying);
        if (open && valid(p) &&
            flying + p->sent.steps + p->next.steps + need <= allowance) {
            if (!kind) {
                atomic_fetch_sub(&p->usage->running, 1);
                return true;
            }
            if (!p->next.steps) p->next.since = monotonic();
            p->next.steps += need;
            return true;
        }
        atomic_fetch_sub(&p->usage->running, 1);
        /* A pending check can take minutes. Leave smbd free to serve
         * other requests. Opens defer and async writes have their own queue. */
        if (now == CHECKING && !bytes) { errno = EBUSY; return false; }
        if (monotonic() > end) { gave_up(end, until); errno = EBUSY; return false; }
        if (!open) {
            await(p, 2, end);
        } else if (p->sent.steps || p->next.steps) {
            confirm(p);
            await(p, 1000, end);
        } else {
            char answer = asked ? 'T' : question(p, end);
            if (answer == 'T' && !kind) return true;
            if (answer == 'T') {
                e->turn = admit(h, kind, bytes, end);
                if (e->turn < 0) gave_up(end, until);
                return e->turn >= 0;
            }
            asked = answer == 'A';
        }
    }
}

static bool begin(vfs_handle_struct *h, struct edit *e, size_t bytes)
{
    return begin_as(h, e, bytes ? "SPW" : "SP1", bytes, monotonic() + WAIT);
}

/* Whether this group is on the disks. EBUSY if that takes too long. */
static bool saved(struct permit *p, uint64_t group, uint64_t until)
{
    const struct changes c = { .from = group, .upto = group };
    while (p->done < group) {
        confirm(p);
        if (p->done >= group) break;
        if (monotonic() > until) { errno = EBUSY; return false; }
        await(p, 1000, until);
    }
    if (!lost(p, &c)) return true;
    errno = EIO;
    return false;
}

/* The edit is over, but a later barrier confirms what it did, if anything. */
static void postpone(struct edit *e, bool changed, bool data)
{
    struct permit *p = e->permit;
    int error = errno;
    atomic_fetch_sub(&p->usage->running, 1);
    p->next.data |= data;
    if (!changed) p->next.steps -= e->steps;
    schedule(p);
    errno = error;
}

static struct changes *changes(vfs_handle_struct *h, files_struct *f)
{
    struct changes *c = VFS_ADD_FSP_EXTENSION(h, f, struct changes, NULL);
    if (c && !c->born) c->born = monotonic();
    return c;
}

static void changed(const struct permit *p, struct changes *c)
{
    if (!c->from || (c->upto <= p->safe && !lost(p, c))) c->from = p->next.id;
    c->upto = p->next.id;
}

/* The edit was made. It may be reported as such once it is on the disks, or
 * once that takes too long. Then a later flush still waits for it. */
static bool finish(struct edit *e, struct changes *c)
{
    struct permit *p = e->permit;
    int error = errno;
    if (e->turn < 0) {
        atomic_fetch_sub(&p->usage->running, 1);
        p->next.data = true;
        p->next.waiting++;
        if (c) changed(p, c);
        if (!saved(p, p->next.id, e->until) && errno != EBUSY) return false;
    } else {
        char response = 0;
        bool told = over_now(e->turn);
        if (told && !ready(e->turn, e->until)) {
            /* An earlier answer must not be read as one about this edit. */
            collect(p);
            p->loose = monotonic();
            if (c) changed(p, c);
            leave(p->handle, e->turn, p, p->next.id);
        } else {
            bool ok = told && recv(e->turn, &response, 1, 0) == 1 && response == 'V';
            close(e->turn);
            if (!ok) { errno = EIO; return false; }
            p->loose = 0;
        }
    }
    errno = error;
    return true;
}

static void written(struct tevent_req *next);

/* The end of an edit that changed no contents. */
static int over(struct edit *e, files_struct *f, int result)
{
    int error = errno;
    struct changes *c = f ? changes(e->permit->handle, f) : NULL;
    errno = error;
    if (e->turn >= 0) return finish(e, c) ? result : -1;
    if (c) changed(e->permit, c);
    errno = error;
    postpone(e, true, false);
    return result;
}

/* Whether the service closes this folder now. */
static bool folder_closing(vfs_handle_struct *h)
{
    const char *folder = lp_parm_const_string(SNUM(h->conn), "enzimos", "folder", "");
    int error = errno;
    char path[128];
    bool found;
    snprintf(path, sizeof(path), "/run/enzimos-server-system/smart/%s.closing", folder);
    become_root();
    found = access(path, F_OK) == 0;
    unbecome_root();
    errno = error;
    return found;
}

/* An edit that was not made. Samba would tell the client that it has no access
 * if the errno stayed EBUSY. */
static int unstarted(vfs_handle_struct *h, int error)
{
    return error == EBUSY && !folder_closing(h) ? EAGAIN : error;
}

static int not_now(vfs_handle_struct *h)
{
    errno = unstarted(h, errno);
    return -1;
}

#define GUARDED(file, size, call) do { \
    struct edit e; \
    if (!begin(h, &e, size)) return not_now(h); \
    return over(&e, file, (call)); \
} while (0)

/* The last batch that holds anything. A flush edits nothing, so it needs no
 * room, but without a batch there would be nothing to wait for. */
static struct batch *last(struct permit *p)
{
    if (!p->sent.steps && !p->next.steps) p->next.steps = steps(0);
    return p->next.steps ? &p->next : &p->sent;
}

/* Confirm what has not been yet. A new permit starts without knowing what the
 * one before it lost. */
static bool barrier(vfs_handle_struct *h, uint64_t until)
{
    struct permit *p = h->data;
    const struct changes c = {
        .from = p->sent.steps ? p->sent.id : p->next.id, .upto = p->next.id
    };
    if (p->fd < 0 && !current(h, until)) return false;
    struct batch *b = last(p);
    b->waiting++;
    if (!saved(p, b->id, until)) return false;
    if (!lost(p, &c)) return true;
    errno = EIO;
    return false;
}

/* Whether a power cut could still take contents that were saved. */
static bool exposed(const struct permit *p)
{
    return p->sent.data || p->next.data || p->loose;
}

/* A power cut may take new files and empty folders that were saved in the last
 * seconds. Nobody waits for those. It must never harm an older file, so
 * everything waits after one was renamed or deleted, and an older file changes
 * only once all flushes that were answered early are safe. */
#define NEW 10000000000U
static bool empty(int dir, const char *name)
{
    int fd = openat(dir, *name ? name : ".", O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    DIR *d = fd < 0 ? NULL : fdopendir(fd);
    struct dirent *entry;
    if (!d) {
        if (fd >= 0) close(fd);
        return false;
    }
    errno = 0;
    while ((entry = readdir(d)) && (!strcmp(entry->d_name, ".") || !strcmp(entry->d_name, "..")));
    bool none = !entry && !errno;
    closedir(d);
    return none;
}
/* Samba makes each folder under another name and then renames it. A new folder
 * that holds something may hold older files that were moved into it. */
static enum age age_of(int dir, const char *name)
{
    struct statx st;
    struct timespec now;
    if (statx(dir, name, AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW, STATX_TYPE | STATX_BTIME, &st))
        return errno == ENOENT ? ABSENT : OLDER;
    if (!(st.stx_mask & STATX_BTIME) || !(S_ISREG(st.stx_mode) || S_ISDIR(st.stx_mode)) ||
        clock_gettime(CLOCK_REALTIME, &now)) return OLDER;
    int64_t age = (now.tv_sec - st.stx_btime.tv_sec) * 1000000000LL +
                  now.tv_nsec - (int64_t)st.stx_btime.tv_nsec;
    if (age < 0 || age >= (int64_t)NEW) return OLDER;
    if (S_ISREG(st.stx_mode)) return BRAND_NEW;
    return empty(dir, name) ? NEW_DIRECTORY : OLDER;
}
static bool brand_new(int dir, const char *name)
{
    enum age age = age_of(dir, name);
    return age == BRAND_NEW || age == NEW_DIRECTORY;
}
static bool just_moved(const struct permit *p)
{
    return p && p->moved && monotonic() - p->moved <= NEW;
}
/* Whether such a file failed to reach the disks and nothing worked since. */
static bool name_lost(const struct permit *p)
{
    return p->replaced > p->safe && p->replaced <= p->done;
}
static bool may_lose_new(vfs_handle_struct *h)
{
    const struct permit *p = h->data;
    uint64_t now = monotonic();
    return p && p->fd >= 0 && valid(p) && !p->losses && !p->loose &&
           !just_moved(p) && p->replaced <= p->safe &&
           (!p->sent.steps || now - p->sent.since < NEW) &&
           (!p->next.steps || now - p->next.since < NEW) &&
           !lp_parm_bool(SNUM(h->conn), "fruit", "time machine", false);
}
static void older_moved(vfs_handle_struct *h)
{
    struct permit *p = own(h);
    if (p) p->moved = monotonic();
}

/* A move deletes right after it copied. Later, a share that stays closed must
 * not keep people from deleting files in the others. */
#define RECENT 600000000000U
static bool moved_to(const struct permit *p)
{
    return p->sent.data || p->next.data || (p->loose && monotonic() - p->loose < RECENT);
}

/* Whether the contents of this file may change now. A program can rely on a
 * copy that it has just flushed. If that copy may be lost, EIO tells every
 * handle that was open by then. */
enum turn { LATER, NOW, NEVER };
static bool uncovered(const struct permit *p, uint64_t since)
{
    return p->done < p->early && p->covered <= since;
}
static enum turn may_change(int dir, const char *name, uint64_t born, uint64_t since)
{
    bool wait = false, hurt = false;
    for (struct permit *p = permits; p; p = p->other) {
        wait |= uncovered(p, since);
        hurt |= p->hurt && born < p->hurt + NEW;
    }
    if ((!wait && !hurt) || age_of(dir, name) != OLDER) return NOW;
    if (hurt) {
        errno = EIO;
        return NEVER;
    }
    for (struct permit *p = permits; p; p = p->other) {
        if (!uncovered(p, since)) continue;
        if (p->early == p->next.id) p->next.waiting++;
        confirm(p);
    }
    return LATER;
}
/* A long copy stays new to the end. Nobody relies on it before a flush. */
static enum turn may_write(files_struct *f, struct changes *c, uint64_t since)
{
    int fd = fsp_get_pathref_fd(f);
    if (c && !c->age) c->age = age_of(fd, "");
    if (c && c->age == BRAND_NEW && !c->flushed) return NOW;
    return may_change(fd, "", c ? c->born : 0, since);
}
/* The handle, or a file by its name. */
static bool wait_to_change(files_struct *f, struct changes *c, int dir, const char *name)
{
    uint64_t begun = monotonic(), until = begun + WAIT;
    enum turn turn;
    while ((turn = f ? may_write(f, c, begun) : may_change(dir, name, begun, begun)) == LATER) {
        struct permit *p = permits;
        if (monotonic() > until) { errno = EBUSY; return false; }
        while (p && !uncovered(p, begun)) p = p->other;
        if (p) await(p, 1000, until);
    }
    return turn == NOW;
}

/* A disk that is slow or starts can keep the service busy for a while. Samba
 * tells the client that its request goes on, and handles it again later. The
 * main thread answers everybody else meanwhile. */
#define LONGEST 55
/* How many requests of one client may wait like that. */
#define MOST 256
static unsigned deferred;

/* Samba 4.25.4 looks into this, so it has to begin like the one in open.c. */
struct deferred_open_record {
    struct smbXsrv_connection *xconn;
    uint64_t mid;
    bool async_open;
    struct tevent_timer *te;
    struct tevent_req *watch_req;
};
/* Those from here are larger than Samba's own. */
struct put_off {
    struct deferred_open_record open;
    uint64_t unused;
};

static int put_off_over(struct put_off *r)
{
    deferred--;
    return 0;
}

static void again(struct tevent_context *ev, struct tevent_timer *te, struct timeval t, void *data)
{
    struct put_off *r = talloc_get_type_abort(data, struct put_off);
    r->open.te = NULL;
    schedule_deferred_open_message_smb(r->open.xconn, r->open.mid);
}

/* This request is handled again. Samba would never answer it if it failed
 * while the record is still there. */
static void resumed(struct smb_request *req)
{
    struct deferred_open_record *r = NULL;
    if (get_deferred_open_message_state(req, &req->request_time, &r) &&
        r && talloc_get_size(r) == sizeof(struct put_off))
        remove_deferred_open_message_smb(req->xconn, req->mid);
}

static bool defer(struct smb_request *req)
{
    const struct timeval most = { .tv_sec = LONGEST };
    struct timeval end = timeval_sum(&req->request_time, &most);
    struct put_off *r;
    if (deferred >= MOST || timeval_expired(&end)) return false;
    r = talloc_zero(NULL, struct put_off);
    if (!r) return false;
    r->open.xconn = req->xconn;
    r->open.mid = req->mid;
    r->open.te = tevent_add_timer(req->sconn->ev_ctx, r, timeval_current_ofs(0, 250000), again, r);
    if (!r->open.te ||
        !push_deferred_open_message_smb(req, most, (struct file_id){0}, &r->open)) {
        TALLOC_FREE(r);
        return false;
    }
    deferred++;
    talloc_set_destructor(r, put_off_over);
    return true;
}

/* Whether what follows this open may need a permit. Looking into a folder does
 * not. Renaming and deleting do, and cannot wait like an open. */
static bool needs_permit(const struct smb_filename *name, uint32_t access, uint32_t disposition)
{
    const uint32_t edits = SEC_FILE_WRITE_DATA | SEC_FILE_APPEND_DATA | SEC_FILE_WRITE_EA |
        SEC_FILE_WRITE_ATTRIBUTE | SEC_STD_DELETE | SEC_GENERIC_WRITE | SEC_GENERIC_ALL;
    if (!VALID_STAT(name->st)) return disposition != FILE_OPEN && disposition != FILE_OVERWRITE;
    if (S_ISDIR(name->st.st_ex_mode)) return access & (SEC_STD_DELETE | SEC_FILE_WRITE_ATTRIBUTE | SEC_GENERIC_ALL);
    return disposition != FILE_OPEN || (access & edits);
}

/* Set if a new folder had to wait too long, and so was not made. */
static bool no_folder;

static NTSTATUS smart_create(vfs_handle_struct *h, struct smb_request *req, files_struct *dir,
        struct smb_filename *name, uint32_t access, uint32_t share, uint32_t disposition,
        uint32_t options, uint32_t attributes, uint32_t oplock, const struct smb2_lease *lease,
        uint64_t size, uint32_t flags, struct security_descriptor *sd, struct ea_list *eas,
        files_struct **result, int *info, const struct smb2_create_blobs *in,
        struct smb2_create_blobs *out)
{
    /* When the last request waited in vain. The next ones hardly wait then, or
     * many together would keep the main thread. */
    static uint64_t vain;
    if (req && req->smb2req) resumed(req);
    if (req && req->smb2req && needs_permit(name, access, disposition)) {
        struct permit *pending = own(h);
        if (pending) ahead_save(pending->pool);
        uint64_t now = monotonic();
        bool tired = vain && now - vain < 1000000000U;
        struct edit e;
        errno = 0;
        if (!begin_as(h, &e, NULL, 0, tired ? now : now + 1000000000U) &&
            errno == EBUSY && !folder_closing(h)) {
            if (!tired) vain = monotonic();
            /* One that Samba put off itself. */
            remove_deferred_open_message_smb(req->xconn, req->mid);
            /* With the request put off, Samba sends no error. */
            if (defer(req)) return NT_STATUS_SHARING_VIOLATION;
            /* Linux treats a busy unlink as an open file and tries to
             * rename it away. If that also fails, it reports EIO. */
            return (options & FILE_DELETE_ON_CLOSE) ? NT_STATUS_RETRY : NT_STATUS_NETWORK_BUSY;
        }
    }
    no_folder = false;
    bool soon = just_moved(h->data);
    NTSTATUS status = SMB_VFS_NEXT_CREATE_FILE(h, req, dir, name, access, share, disposition,
                                               options, attributes, oplock, lease, size, flags,
                                               sd, eas, result, info, in, out);
    if (NT_STATUS_IS_OK(status) && info && *info == FILE_WAS_CREATED && result && *result) {
        struct changes *c = changes(h, *result);
        if (c) c->created = true;
        if (c) c->replaces = soon && !(*result)->fsp_flags.is_directory;
    }
    if (no_folder && req && req->smb2req && NT_STATUS_EQUAL(status, NT_STATUS_NETWORK_BUSY) &&
        defer(req)) return NT_STATUS_SHARING_VIOLATION;
    return status;
}

static int smart_openat(vfs_handle_struct *h, const files_struct *dir,
        const struct smb_filename *name, files_struct *fsp, const struct vfs_open_how *how)
{
    if (!(how->flags & (O_CREAT | O_TRUNC | O_WRONLY | O_RDWR)))
        return SMB_VFS_NEXT_OPENAT(h, dir, name, fsp, how);
    saving_hint(h, NULL);
    bool same = !(how->flags & (O_CREAT | O_TRUNC));
    struct edit e;
    if (((how->flags & O_TRUNC) &&
         !wait_to_change(NULL, NULL, fsp_get_pathref_fd(dir), name->base_name)) ||
        !begin(h, &e, (how->flags & O_TRUNC) ? (128U << 10) : 0)) {
        /* Samba tries again for this one, and for no other. */
        return not_now(h);
    }
    int fd = SMB_VFS_NEXT_OPENAT(h, dir, name, fsp, how);
    if (e.turn < 0 && (same || fd < 0)) {
        if (fd >= 0) changes(h, fsp);
        postpone(&e, false, false);
        return fd;
    }
    if (over(&e, fd < 0 ? NULL : fsp, 0) == 0) return fd;
    if (fd >= 0) close(fd);
    errno = EIO;
    return -1;
}
static void forget_keys(struct permit *p, files_struct *f)
{
    if (!p) return;
    for (size_t i = 0; i < ARRAY_SIZE(p->keys); i++)
        if (p->keys[i].file == f) p->keys[i] = (struct resume){0};
}

/* Closing waits for nothing, but tells what is already known. */
static int smart_close(vfs_handle_struct *h, files_struct *f)
{
    const struct changes *c = VFS_FETCH_FSP_EXTENSION(h, f);
    bool ok = !c || !lost(h->data, c);
    struct permit *p = h->data;
    if (p && c && c->replaces) p->replaced = MAX(p->replaced, c->upto);
    forget_keys(h->data, f);
    ahead_closed(f);
    int result = SMB_VFS_NEXT_CLOSE(h, f);
    if (ok) return result;
    errno = EIO;
    return -1;
}
/* As on any other share, a power cut can take what was saved in the last
 * seconds. Only a flush waits for the disks. */
static ssize_t smart_pwrite(vfs_handle_struct *h, files_struct *f, const void *buf, size_t n, off_t off)
{
    saving_hint(h, NULL);
    struct changes *c = changes(h, f);
    struct edit e;
    if (c && lost(h->data, c)) {
        errno = EIO;
        return -1;
    }
    if (!wait_to_change(f, c, -1, NULL)) return -1;
    if (!begin(h, &e, n)) return not_now(h);
    ssize_t count = SMB_VFS_NEXT_PWRITE(h, f, buf, n, off);
    if (e.turn >= 0 || !c) return finish(&e, c) ? count : -1;
    changed(e.permit, c);
    postpone(&e, true, true);
    return count;
}
/* False if there is no room for this write yet. */
static bool start(struct writing *w)
{
    struct permit *p = w->permit;
    uint64_t need = steps(w->n);
    struct tevent_req *next;
    if (p->fd < 0) return false;
    atomic_fetch_add(&p->usage->running, 1);
    if (state(p) != OPEN || !valid(p) ||
        p->flying + p->sent.steps + p->next.steps + need >
            ahead(atomic_load(&p->control->allowance))) {
        atomic_fetch_sub(&p->usage->running, 1);
        return false;
    }
    next = SMB_VFS_NEXT_PWRITE_SEND(w, w->ev, w->handle, w->f, w->buf, w->n, w->off);
    if (!next) {
        atomic_fetch_sub(&p->usage->running, 1);
        w->permit = NULL;
        tevent_req_error(w->req, ENOMEM);
        return true;
    }
    p->flying += need;
    w->life = p->life;
    w->running = true;
    DLIST_ADD_END(p->running, w);
    tevent_req_set_callback(next, written, w);
    return true;
}

static void written(struct tevent_req *next)
{
    struct writing *w = tevent_req_callback_data(next, struct writing);
    struct permit *p = w->permit;
    struct changes *c = VFS_FETCH_FSP_EXTENSION(w->handle, w->f);
    w->count = SMB_VFS_PWRITE_RECV(next, &w->aio);
    TALLOC_FREE(next);
    if (p) DLIST_REMOVE(p->running, w);
    w->permit = NULL;
    if (p && w->life == p->life && c) {
        uint64_t need = steps(w->n);
        /* Even a write that failed can have changed something. */
        p->flying -= need;
        if (!p->next.steps) p->next.since = monotonic();
        p->next.steps += need;
        p->next.data = true;
        changed(p, c);
        atomic_fetch_sub(&p->usage->running, 1);
    } else {
        /* No barrier covers it any more. */
        w->count = -1;
        w->aio.error = EIO;
        if (p) p->loose = monotonic();
    }
    tevent_req_done(w->req);
    if (!p) return;
    if (p->ending && !p->flying) drop(p, false);
    if (p->fd >= 0) schedule(p);
    push(p);
}

/* The pool is too full to write ahead, so this write goes alone. Everything
 * after it waits. */
static void alone_over(struct writing *w, int error)
{
    struct permit *p = w->permit;
    TALLOC_FREE(w->turn);
    w->permit = NULL;
    if (p) p->alone = NULL;
    if (error == EBUSY && p && !w->ended && monotonic() - w->since < PATIENCE) {
        w->permit = p;
        DLIST_ADD(p->queue, w);
        return poke(p, 500);
    }
    if (error) tevent_req_error(w->req, w->ended ? error : unstarted(w->handle, error));
    else tevent_req_done(w->req);
    if (p) poke(p, 0);
}
static void alone_answer(struct tevent_context *ev, struct tevent_fd *fde, uint16_t flags, void *data)
{
    struct writing *w = data;
    char response = 0;
    int error = 0;
    ssize_t n = recv(w->fd, &response, 1, 0);
    if (w->ended) {
        if (n != 1 || response != 'V') return alone_over(w, EIO);
        if (w->permit) tighten(w->permit, w->told);
        return alone_over(w, 0);
    }
    if (n != 1 || response != 'A') {
        refused(n == 1 ? response : 0);
        return alone_over(w, errno);
    }
    /* Everything else is on the disks, so this only fills memory. In one go,
     * because Samba could exit between the two answers. */
    if (!w->permit || !change_to_user_and_service_by_fsp(w->f)) {
        error = EACCES;
    } else {
        w->count = SMB_VFS_NEXT_PWRITE(w->handle, w->f, w->buf, w->n, w->off);
        if (w->count < 0) w->aio.error = errno;
    }
    w->ended = true;
    w->told = monotonic();
    if (!over_now(w->fd)) error = EIO;
    if (error) alone_over(w, error);
}
static void write_alone(struct permit *p, struct writing *w)
{
    p->alone = w;
    w->fd = ask(w->handle, "SPW", true, w->n);
    if (w->fd < 0) return alone_over(w, errno);
    w->turn = tevent_add_fd(w->ev, w, w->fd, TEVENT_FD_READ, alone_answer, w);
    if (w->turn) return tevent_fd_set_auto_close(w->turn);
    leave(w->handle, w->fd, NULL, 0);
    alone_over(w, ENOMEM);
}

/* Start the writes that wait, in their order. Whatever they still wait for
 * calls this again. */
static void push(struct permit *p)
{
    struct writing *w;
    while (!p->alone && (w = p->queue)) {
        char answer = p->answer;
        bool alone = false;
        if (p->fd < 0) {
            if (!change_to_user_and_service_by_fsp(w->f)) errno = EACCES;
            else if (current(w->handle, monotonic())) continue;
            if (errno == EBUSY && monotonic() - w->since < PATIENCE) return poke(p, 500);
            DLIST_REMOVE(p->queue, w);
            w->permit = NULL;
            tevent_req_error(w->req, unstarted(w->handle, errno));
            continue;
        }
        ahead_save(p->pool);
        enum turn turn = may_write(w->f, VFS_FETCH_FSP_EXTENSION(w->handle, w->f), w->since);
        if (turn == LATER && monotonic() - w->since < PATIENCE) return poke(p, 5);
        if (turn != NOW) {
            DLIST_REMOVE(p->queue, w);
            w->permit = NULL;
            tevent_req_error(w->req, turn == LATER ? unstarted(w->handle, EBUSY) : EIO);
            continue;
        }
        DLIST_REMOVE(p->queue, w);
        if (start(w)) continue;
        if (state(p) != OPEN || !valid(p)) {
            if (monotonic() - w->since > PATIENCE) {
                w->permit = NULL;
                tevent_req_error(w->req, unstarted(w->handle, EBUSY));
                continue;
            }
            DLIST_ADD(p->queue, w);
            return poke(p, 5);
        }
        if (!p->sent.steps && !p->next.steps && !p->flying) {
            p->answer = 0;
            /* A write can need more than everybody gets. */
            alone = answer == 'T' || answer == 'A';
        }
        if (!alone) {
            DLIST_ADD(p->queue, w);
            if (p->sent.steps || p->next.steps) confirm(p);
            else if (!p->flying && !p->asking) p->asking = tell(p, 'M');
            return;
        }
        if (change_to_user_and_service_by_fsp(w->f)) {
            write_alone(p, w);
        } else {
            w->permit = NULL;
            tevent_req_error(w->req, EACCES);
        }
    }
}
static bool batch_dir(const char *path)
{
    static const char prefix[] = ".files-app-stage.batch.";
    const char *leaf = strrchr(path, '/');
    return strncmp(leaf ? leaf + 1 : path, prefix, sizeof(prefix) - 1) == 0;
}

/* The reply belongs only to the handle that created and flushed this
 * marker. A normal share reads back the question unchanged. */
static void batch_reply(vfs_handle_struct *h, files_struct *f, void *buf, off_t off, ssize_t count)
{
    if (off || count != 4096) return;
    const struct changes *c = VFS_FETCH_FSP_EXTENSION(h, f);
    if (c && c->confirmed && !memcmp(buf, "Files sync?", 11))
        memcpy(buf, "Files sync!", 11);
}

static ssize_t smart_pread(vfs_handle_struct *h, files_struct *f, void *buf, size_t n, off_t off)
{
    struct permit *reader = own(h);
    if (reader) ahead_reader(reader->pool, f);
    ssize_t count = current_soon(h) ? SMB_VFS_NEXT_PREAD(h, f, buf, n, off) : -1;
    batch_reply(h, f, buf, off, count);
    return count;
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
    saving_hint(h, NULL);
    struct edit e;
    if (!begin(h, &e, 0)) {
        not_now(h);
        no_folder = errno == EAGAIN;
        return -1;
    }
    return over(&e, NULL, checked_mkdir(h, dir, name, mode));
}
static int smart_rename(vfs_handle_struct *h, files_struct *src, const struct smb_filename *a,
        files_struct *dst, const struct smb_filename *b, const struct vfs_rename_how *how)
{
    saving_hint(h, NULL);
    /* A name that was in use must never point to contents that are not safe.
     * The kernel itself keeps names and new files in order. If that takes too
     * long, nothing is renamed, and trying again finds it done. */
    struct edit e;
    uint64_t until = monotonic() + WAIT;
    bool waiting = !may_lose_new(h), soon = just_moved(h->data);
    if (waiting && h->data && exposed(h->data) && !barrier(h, until)) return not_now(h);
    /* A new file or empty folder must not extend an earlier delete's wait. The
     * file could be the replacement for the deleted one, so the next flush
     * confirms its name, however long after the delete that is. */
    /* CIFS sends ReplaceIfExists even for RENAME_NOREPLACE. Recovery
     * can also publish a stage older than NEW. */
    const struct vfs_rename_how guarded = { .flags = how->flags | VFS_RENAME_HOW_NO_REPLACE };
    if (batch_dir(src->fsp_name->base_name)) how = &guarded;
    enum age age = age_of(fsp_get_pathref_fd(src), a->base_name);
    if (age == BRAND_NEW || age == NEW_DIRECTORY) {
        const struct vfs_rename_how free = { .flags = how->flags | VFS_RENAME_HOW_NO_REPLACE };
        if (!begin_as(h, &e, "SP1", 0, until)) return not_now(h);
        int done = over(&e, NULL, checked_rename(h, src, a, dst, b, &free));
        if (done == 0 && soon && age == BRAND_NEW) {
            struct permit *p = h->data;
            p->replaced = MAX(p->replaced, last(p)->id);
        }
        if (done == 0 || errno != EEXIST || how->flags == free.flags) return done;
    }
    if (!waiting && h->data && exposed(h->data) && !barrier(h, until)) return not_now(h);
    if (!begin_as(h, &e, "SP1", 0, until)) return not_now(h);
    older_moved(h);
    return over(&e, NULL, checked_rename(h, src, a, dst, b, how));
}
/* Samba maps EINTR to STATUS_RETRY. Use it only before a file
 * deletion starts, including a timeout waiting for the copy. */
static int delete_later(vfs_handle_struct *h, int flags)
{
    if (errno == EBUSY && !folder_closing(h)) errno = (flags & AT_REMOVEDIR) ? EAGAIN : EINTR;
    return -1;
}

static int smart_unlink(vfs_handle_struct *h, files_struct *dir, const struct smb_filename *name, int flags)
{
    saving_hint(h, NULL);
    struct edit e;
    uint64_t until = monotonic() + WAIT;
    /* A move to another share copies the file and then deletes it here. */
    for (struct permit *p = permits; p; p = p->other) {
        if (p->handle == h ? !exposed(p) : !moved_to(p)) continue;
        if (p->loose || p->handle == h
                ? !barrier(p->handle, until)
                : !saved(p, p->next.data ? p->next.id : p->sent.id, until)) return delete_later(h, flags);
    }
    if (!brand_new(fsp_get_pathref_fd(dir), name->base_name)) older_moved(h);
    if (!begin_as(h, &e, "SPD", 0, until)) return delete_later(h, flags);
    return over(&e, NULL, SMB_VFS_NEXT_UNLINKAT(h, dir, name, flags));
}
static int smart_truncate(vfs_handle_struct *h, files_struct *f, off_t size)
{
    saving_hint(h, NULL);
    struct changes *c = changes(h, f);
    if (!wait_to_change(f, c, -1, NULL)) return not_now(h);
    /* Charge a full compression cluster even for a one-byte tail. */
    GUARDED(f, 128U << 10, SMB_VFS_NEXT_FTRUNCATE(h, f, size));
}
static int smart_times(vfs_handle_struct *h, files_struct *f, struct smb_file_time *ft)
{
    saving_hint(h, NULL);
    GUARDED(f, 0, SMB_VFS_NEXT_FNTIMES(h, f, ft));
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
/* A resume key must have been issued by this tree. Resolve it only among
 * its live opens, using Samba 4.25.4's two open IDs. Samba checks it again
 * against its own token table and checks the byte locks before copying. */
static files_struct *issued(files_struct *f, void *data)
{
    struct resume *key = data;
    if (!f->op || !f->op->global) return NULL;
    return f->op->global->open_persistent_id == BVAL(key->key, 0) &&
           f->op->global->open_volatile_id == BVAL(key->key, 8) ? f : NULL;
}

static void remember_key(struct permit *p, struct resume key)
{
    struct resume *vacant = NULL;
    for (size_t i = 0; i < ARRAY_SIZE(p->keys); i++) {
        if (p->keys[i].file == key.file) {
            p->keys[i] = key;
            return;
        }
        if (!vacant && !p->keys[i].file) vacant = &p->keys[i];
    }
    if (!vacant) vacant = &p->keys[p->next_key++ % ARRAY_SIZE(p->keys)];
    *vacant = key;
}

static files_struct *source_for(struct permit *p, const DATA_BLOB *token)
{
    for (size_t i = 0; i < ARRAY_SIZE(p->keys); i++) {
        struct resume *k = &p->keys[i];
        if (!k->file || memcmp(k->key, token->data, sizeof(k->key))) continue;
        files_struct *f = files_forall(p->handle->conn->sconn, issued, k);
        if (f && f == k->file && f->conn == p->handle->conn) return f;
    }
    return NULL;
}

static bool live_file(files_struct *f, struct permit *p, uint32_t access, const char **folder)
{
    connection_struct *conn = f->conn;
    struct statx st;
    const struct auth_session_info *user = who(p->handle, folder);
    if (!user || p->fd < 0 || !valid(p) ||
        p->uid != user->unix_token->uid || !dom_sid_equal(&p->sid, &user->security_token->sids[0]) ||
        !conn->tcon || !conn->tcon_done || !NT_STATUS_IS_OK(conn->tcon->status) ||
        !f->op || f->op->tcon != conn->tcon || !NT_STATUS_IS_OK(f->op->status) ||
        f->vuid != conn->vuid || f->fsp_flags.closing || !(f->access_mask & access) ||
        !(conn->share_access & access) || !f->fsp_name || f->fsp_name->twrp ||
        f->fsp_name->stream_name || !ordinary_name(f->fsp_name->base_name) ||
        conn->hide_list || !conn->veto_list || !conn->veto_list[0].name ||
        strcmp(conn->veto_list[0].name, ".enzimos-restore-*") || conn->veto_list[1].name ||
        lp_hide_unreadable(SNUM(conn)) || lp_hide_unwriteable_files(SNUM(conn)) ||
        lp_hide_special_files(SNUM(conn)) || lp_hide_new_files_timeout(SNUM(conn))) return false;
    if (statx(fsp_get_io_fd(f), "", AT_EMPTY_PATH, STATX_TYPE | STATX_MNT_ID, &st) ||
        !(st.stx_mask & STATX_MNT_ID) || !S_ISREG(st.stx_mode) ||
        !st.stx_mnt_id || st.stx_mnt_id != p->control->mount) return false;
    return true;
}

/* The service records app use before attaching the mount. A stale record
 * can only leave the copy to the client. Never open a client file here. */
static bool ordinary_shares(const char *a, const char *b)
{
    char path[128];
    const char *ids[] = { a, b };
    for (unsigned i = 0; i < 2; i++) {
        snprintf(path, sizeof(path), "/run/enzimos-server-system/smart/%s.ready", ids[i]);
        if (access(path, F_OK)) return false;
        snprintf(path, sizeof(path), "/run/enzimos-server-system/smart/%s.people", ids[i]);
        if (!access(path, F_OK) || errno != ENOENT) return false;
    }
    DIR *d = opendir("/var/lib/enzimos-server-system/app-folders");
    if (!d) return errno == ENOENT;
    struct dirent *entry;
    errno = 0;
    while ((entry = readdir(d)))
        if (strstr(entry->d_name, a) || strstr(entry->d_name, b)) break;
    bool ok = !entry && !errno;
    closedir(d);
    return ok;
}

static bool headroom(const uint8_t *id, uint64_t *left);

/* What the parts before `from` needed is already gone from the room. */
static bool room_for_copy(files_struct *src, files_struct *dst, off_t from)
{
    struct btrfs_ioctl_fs_info_args info = {0};
    struct stat st;
    uint64_t left;
    return !fstat(fsp_get_io_fd(src), &st) &&
           !ioctl(fsp_get_io_fd(dst), BTRFS_IOC_FS_INFO, &info) &&
           headroom(info.fsid, &left) && (st.st_size <= from || (uint64_t)(st.st_size - from) <= left);
}

/* Each storage area is a file system of its own. */
enum { UNKNOWN_AREA, SAME_AREA, OTHER_AREA };
static int areas(const struct control *a, const struct control *b)
{
    if (!a->mount || !b->mount || !b->edit || !a->home[0] || !b->home[0]) return UNKNOWN_AREA;
    for (unsigned i = 0; i < ARRAY_SIZE(a->home); i++)
        if (a->home[i] != b->home[i]) return OTHER_AREA;
    return SAME_AREA;
}

/* A share is paused for a moment after a quiet time. Only a direct copy needs
 * both open: otherwise each read and write waits for its own permit. */
static bool across(struct permit *from, struct permit *to, files_struct *dst, const DATA_BLOB *token,
                   off_t offset)
{
    const char *a, *b;
    files_struct *src = source_for(from, token);
    bool direct = areas(from->control, to->control) != OTHER_AREA;
    if (!src || (direct && (state(from) != OPEN || state(to) != OPEN)) ||
        !src->op->session || !dst->op || src->op->session != dst->op->session ||
        src->vuid != dst->vuid || dst->conn->read_only ||
        !live_file(src, from, SEC_FILE_READ_DATA, &a) ||
        !live_file(dst, to, SEC_FILE_WRITE_DATA, &b) || !strcmp(a, b) ||
        !dom_sid_equal(&from->sid, &to->sid)) return false;
    become_root();
    bool ok = ordinary_shares(a, b);
    unbecome_root();
    return ok && room_for_copy(src, dst, offset);
}

/* Parallel copies can request several keys before the first COPYCHUNK. */
static NTSTATUS copy_key_recv(struct tevent_req *req, vfs_handle_struct *h,
        TALLOC_CTX *mem, uint32_t *flags, uint64_t *length, DATA_BLOB *key)
{
    NTSTATUS status = SMB_VFS_NEXT_OFFLOAD_READ_RECV(req, h, mem, flags, length, key);
    struct permit *p = own(h);
    if (p && NT_STATUS_IS_OK(status) && key->length == sizeof(p->keys[0].key)) {
        struct resume k = {0};
        memcpy(k.key, key->data, sizeof(k.key));
        k.file = files_forall(h->conn->sconn, issued, &k);
        if (k.file && k.file->conn == h->conn)
            remember_key(p, k);
    }
    return status;
}

struct copying {
    vfs_handle_struct *handle;
    NTSTATUS status;
    off_t requested, copied;
};

static void copied_chunk(struct tevent_req *subreq)
{
    struct tevent_req *req = tevent_req_callback_data(subreq, struct tevent_req);
    struct copying *copy = tevent_req_data(req, struct copying);
    copy->status = SMB_VFS_NEXT_OFFLOAD_WRITE_RECV(copy->handle, subreq, &copy->copied);
    if (NT_STATUS_IS_OK(copy->status) && copy->copied < copy->requested)
        copy->status = NT_STATUS_IO_DEVICE_ERROR;
    TALLOC_FREE(subreq);
    tevent_req_done(req);
}

static struct tevent_req *copy_send(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, uint32_t code, DATA_BLOB *token,
        off_t src, files_struct *dst, off_t off, off_t n)
{
    struct permit *p = h->data;
    struct copying *copy;
    struct tevent_req *req = tevent_req_create(mem, &copy, struct copying);
    struct tevent_req *subreq;
    struct changes *c;
    struct edit e;
    if (!req) return NULL;
    *copy = (struct copying){ .handle = h, .status = NT_STATUS_NOT_SUPPORTED, .requested = n };
    if ((code != FSCTL_SRV_COPYCHUNK && code != FSCTL_SRV_COPYCHUNK_WRITE) ||
        n <= 0 || n > (1 << 20) || !p || token->length != sizeof(p->keys[0].key)) goto done;
    struct permit *from = p;
    if (!source_for(p, token)) {
        for (from = permits; from; from = from->other)
            if (from->handle->conn->sconn == h->conn->sconn &&
                from->handle->conn->vuid == h->conn->vuid && source_for(from, token)) break;
        if (!from || !current_soon(from->handle)) goto done;
    }
    c = changes(h, dst);
    if (!c || lost(h->data, c) || may_write(dst, c, monotonic()) != NOW ||
        c->age != BRAND_NEW || c->flushed) goto done;
    if (from != p && from->control && p->control &&
        areas(from->control, p->control) == OTHER_AREA) {
        /* Nothing can be copied directly between two file systems. Samba
         * reads and writes instead, and both ask for their own permit. */
        if (!c->created || !across(from, p, dst, token, src)) goto done;
        subreq = SMB_VFS_NEXT_OFFLOAD_WRITE_SEND(h, req, ev, code, token, src, dst, off, n);
        goto sent;
    }
    saving_hint(h, req);
    if (!begin(h, &e, n)) goto done;
    if (e.turn >= 0) {
        if (!finish(&e, NULL)) copy->status = NT_STATUS_IO_DEVICE_ERROR;
        goto done;
    }

    if (from == p && !source_for(p, token)) {
        postpone(&e, false, false);
        goto done;
    }
    if (from != p) {
        /* Hold both mounts through Samba's direct copy, as in begin_as. */
        if (from->fd < 0 || !from->usage || !from->control || !p->control ||
            areas(from->control, p->control) != SAME_AREA) {
            postpone(&e, false, false);
            goto done;
        }
        atomic_fetch_add(&from->usage->running, 1);
        if (!c->created || !across(from, p, dst, token, src)) {
            atomic_fetch_sub(&from->usage->running, 1);
            postpone(&e, false, false);
            goto done;
        }
        /* Samba 4.25.4 issues its first buffered read inside send too.
         * Refuse it before any work can outlive the source permit. */
        from->direct_only = true;
    }
    subreq = SMB_VFS_NEXT_OFFLOAD_WRITE_SEND(h, req, ev, code, token, src, dst, off, n);
    if (from != p) {
        from->direct_only = false;
        atomic_fetch_sub(&from->usage->running, 1);
    }
    changed(e.permit, c);
    postpone(&e, true, true);
sent:
    if (subreq) {
        tevent_req_set_callback(subreq, copied_chunk, req);
        return req;
    }
    copy->status = NT_STATUS_NO_MEMORY;
done:
    tevent_req_done(req);
    return tevent_req_post(req, ev);
}

static NTSTATUS copy_recv(vfs_handle_struct *h, struct tevent_req *req, off_t *copied)
{
    struct copying *copy = tevent_req_data(req, struct copying);
    NTSTATUS status = copy->status;
    *copied = copy->copied;
    tevent_req_received(req);
    return status;
}

static int waiter_gone(struct waiter *w)
{
    if (w->permit && w->file) DLIST_REMOVE(w->permit->files, w);
    else if (w->permit) DLIST_REMOVE(w->permit->waiters, w);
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

static void join(struct waiter *w, struct permit *p, uint64_t group)
{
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

/* Samba keeps a request until its answer, except when the client is gone. */
static int writing_gone(struct writing *w)
{
    struct permit *p = w->permit;
    if (!p) return 0;
    if (p->alone == w) p->alone = NULL;
    else if (w->running) DLIST_REMOVE(p->running, w);
    else DLIST_REMOVE(p->queue, w);
    return 0;
}

static struct tevent_req *write_send(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, files_struct *f, const void *buf, size_t n, off_t off)
{
    struct writing *w;
    const struct changes *c = changes(h, f);
    struct tevent_req *req = tevent_req_create(mem, &w, struct writing);
    if (!req) return NULL;
    saving_hint(h, req);
    tevent_req_defer_callback(req, ev);
    *w = (struct writing){ .handle = h, .ev = ev, .req = req, .f = f, .buf = buf, .n = n,
                           .off = off, .since = monotonic(), .count = -1 };
    errno = EIO;
    if (!c || ev != h->conn->sconn->ev_ctx) {
        w->count = smart_pwrite(h, f, buf, n, off);
        if (w->count < 0) tevent_req_error(req, errno);
        else tevent_req_done(req);
    } else if (lost(h->data, c) || !(w->permit = current_soon(h))) {
        tevent_req_error(req, errno);
    } else {
        struct permit *p = w->permit;
        bool first = !p->queue;
        talloc_set_destructor(w, writing_gone);
        DLIST_ADD_END(p->queue, w);
        if (first) push(p);
    }
    return tevent_req_is_in_progress(req) ? req : tevent_req_post(req, ev);
}
static ssize_t write_recv(struct tevent_req *req, struct vfs_aio_state *aio)
{
    struct writing *w = tevent_req_data(req, struct writing);
    ssize_t count = w->count;
    if (tevent_req_is_unix_error(req, &aio->error)) count = -1;
    else *aio = w->aio;
    tevent_req_received(req);
    return count;
}

/* Wait for all that this connection has edited. */
static bool wait_for_all(struct waiter *w, struct permit *p)
{
    if (p->fd < 0 && !current_soon(p->handle)) return false;
    struct batch *b = last(p);
    b->waiting++;
    join(w, p, b->id);
    confirm(p);
    return true;
}

/* The file is on the disks. The service still has to look whether they were
 * all there. */
static void file_synced(struct tevent_req *done)
{
    struct waiter *w = tevent_req_callback_data(done, struct waiter);
    struct permit *p = w->permit;
    struct vfs_aio_state aio = {0};
    files_struct *f = w->file;
    int result = SMB_VFS_FSYNC_RECV(done, &aio);
    TALLOC_FREE(done);
    if (!p) {
        tevent_req_error(w->req, EIO);
    } else if (result == 0 && !lost(p, &w->changed) && p->fd >= 0 && valid(p) &&
               tell(p, 'K')) {
        w->group = ++p->checks;
    } else {
        if (result) unsaved(p, w);
        DLIST_REMOVE(p->files, w);
        w->permit = NULL;
        w->file = NULL;
        if (result || lost(p, &w->changed)) tevent_req_error(w->req, result ? aio.error : EIO);
        else if (!change_to_user_and_service_by_fsp(f)) tevent_req_error(w->req, EACCES);
        else if (!wait_for_all(w, p)) tevent_req_error(w->req, errno);
    }
}

/* An older file can go to the disks without everything else. What was edited
 * before stays in its batch, which nobody waits for. After a rename or delete
 * everything goes together, so that names and contents stay in order. */
static bool sync_alone(vfs_handle_struct *h, struct waiter *w, struct tevent_context *ev,
                       files_struct *f)
{
    struct permit *p = h->data;
    struct tevent_req *next;
    int fd = fsp_get_io_fd(f);
    /* Several flushes at once are quicker together. */
    if (p->files || p->sent.waiting || p->next.waiting) return false;
    if (just_moved(p) || p->replaced > p->safe) return false;
    if (p->fd < 0 || !valid(p) || !atomic_load(&p->control->lone) || p->loose || p->losses ||
        fd < 0 || age_of(fd, "") != OLDER || f->fsp_flags.is_directory ||
        !(next = SMB_VFS_NEXT_FSYNC_SEND(w, ev, h, f))) return false;
    w->permit = p;
    w->file = f;
    w->safe = p->safe;
    DLIST_ADD_END(p->files, w);
    talloc_set_destructor(w, waiter_gone);
    tevent_req_set_callback(next, file_synced, w);
    return true;
}

/* A client can write through one handle and flush through another. */
static struct tevent_req *sync_send(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, files_struct *f)
{
    struct permit *p = h->data;
    const struct changes *c = VFS_FETCH_FSP_EXTENSION(h, f);
    struct waiter *w = wait_for(mem, ev);
    if (!w) return NULL;
    saving_hint(h, w->req);
    errno = EIO;
    if (c) w->changed = *c;
    bool replaces = false;
    for (files_struct *g = file_find_di_first(h->conn->sconn, f->file_id, true); g;
         g = file_find_di_next(g, true)) {
        struct changes *other = g->conn == h->conn ? changes(h, g) : NULL;
        if (other) other->flushed = true;
        replaces |= p && other && other->replaces && other->upto > p->safe;
    }
    if (lost(p, &w->changed)) return posted(w, ev, false);
    if (c && c->created && f->fsp_name && !f->fsp_name->stream_name) {
        const char *path = f->fsp_name->base_name;
        const char *leaf = strrchr(path, '/');
        if (leaf && (!strcmp(leaf, "/.sync-probe") || !strcmp(leaf, "/.sync-before") ||
                     !strcmp(leaf, "/.sync-after"))) {
            char *parent = talloc_strndup(w, path, leaf - path);
            if (!parent) return posted(w, ev, false);
            if (batch_dir(parent)) {
                /* Start a fresh group even if a previous sync is in flight. */
                struct edit e;
                struct changes *reply = changes(h, f);
                if (!reply) return posted(w, ev, false);
                reply->confirmed = false;
                uint64_t until = monotonic() + WAIT;
                if (!begin_as(h, &e, "SP1", 0, until) || over(&e, f, 0) < 0)
                    return posted(w, ev, false);
                p = h->data;
                w->changed = *reply;
                if (lost(p, reply)) return posted(w, ev, false);
                w->marker = reply;
                if (ev != h->conn->sconn->ev_ctx || p->fd < 0)
                    return posted(w, ev, barrier(h, until) && !lost(p, reply));
                uint64_t now = monotonic();
                if (now >= until) { errno = EBUSY; return posted(w, ev, false); }
                uint64_t left = (until - now) / 1000;
                if (!tevent_req_set_endtime(w->req, ev,
                        tevent_timeval_current_ofs(left / 1000000, left % 1000000)))
                    return tevent_req_post(w->req, ev);
                if (wait_for_all(w, p)) return w->req;
                return posted(w, ev, false);
            }
        }
    }
    if (!p || !(p->sent.steps || p->next.steps || p->loose))
        return posted(w, ev, !p || !name_lost(p));
    if (!replaces && may_lose_new(h) && brand_new(fsp_get_pathref_fd(f), "")) {
        p->early = last(p)->id;
        return posted(w, ev, true);
    }
    /* Nobody else would look at the service's socket. */
    if (ev != h->conn->sconn->ev_ctx) {
        bool ok = barrier(h, monotonic() + WAIT);
        return posted(w, ev, ok && !lost(p, &w->changed));
    }
    if (sync_alone(h, w, ev, f) || wait_for_all(w, p)) return w->req;
    return posted(w, ev, false);
}
static int sync_recv(struct tevent_req *req, struct vfs_aio_state *aio)
{
    int result = tevent_req_is_unix_error(req, &aio->error) ? -1 : 0;
    struct waiter *w = tevent_req_data(req, struct waiter);
    if (!result && w->marker) w->marker->confirmed = true;
    tevent_req_received(req);
    return result;
}

/* Reads run on Samba's worker threads. What a permit allowed when the read
 * began must still hold when its data leaves. */
struct reading {
    vfs_handle_struct *handle;
    files_struct *file;
    void *buf;
    size_t bytes;
    off_t offset;
    uint64_t until, life;
    struct tevent_context *ev;
    const struct permit *permit;
    struct vfs_aio_state aio;
    ssize_t count;
};
static void start_read(struct tevent_context *ev, struct tevent_timer *timer,
                       struct timeval now, void *data);
static void read_done(struct tevent_req *done)
{
    struct tevent_req *req = tevent_req_callback_data(done, struct tevent_req);
    struct reading *r = tevent_req_data(req, struct reading);
    r->count = SMB_VFS_PREAD_RECV(done, &r->aio);
    TALLOC_FREE(done);
    if (r->count >= 0 && r->permit->fd >= 0 && valid(r->permit) &&
        r->life != r->permit->life && monotonic() < r->until) {
        /* A new permit says nothing about what was read under the last one. */
        tevent_req_nomem(tevent_add_timer(r->ev, r, timeval_zero(), start_read, req), req);
        return;
    }
    if (r->count >= 0 && (r->permit->fd < 0 || !valid(r->permit) || r->life != r->permit->life)) {
        r->count = -1;
        r->aio.error = EIO;
    }
    batch_reply(r->handle, r->file, r->buf, r->offset, r->count);
    tevent_req_done(req);
}
/* A new connection can still be waiting for its first permit after WAIT.
 * Leave Samba free to handle other requests while the same answer is due. */
static void start_read(struct tevent_context *ev, struct tevent_timer *timer,
                       struct timeval now, void *data)
{
    struct tevent_req *req = data, *next;
    struct reading *r = tevent_req_data(req, struct reading);
    struct permit *reader = own(r->handle);
    if (reader) ahead_reader(reader->pool, r->file);
    if (!timer) {
        r->permit = current_soon(r->handle);
    } else if (!change_to_user_and_service_by_fsp(r->file)) {
        tevent_req_error(req, EACCES);
        return;
    } else {
        r->permit = current(r->handle, monotonic());
    }
    if (!r->permit) {
        struct permit *p = r->handle->data;
        int error = errno;
        if (error == EBUSY && p && p->wish >= 0 && monotonic() < r->until &&
            !folder_closing(r->handle)) {
            tevent_req_nomem(tevent_add_timer(ev, r, timeval_current_ofs(0, 250000),
                                               start_read, req), req);
            return;
        }
        tevent_req_error(req, error);
        return;
    }
    r->life = r->permit->life;
    ahead_read(r->file, r->offset, r->bytes, r->permit->pool);
    next = SMB_VFS_NEXT_PREAD_SEND(r, ev, r->handle, r->file, r->buf, r->bytes, r->offset);
    if (!tevent_req_nomem(next, req)) tevent_req_set_callback(next, read_done, req);
}
static struct tevent_req *read_send(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, files_struct *f, void *buf, size_t n, off_t off)
{
    struct reading *r;
    struct tevent_req *req = tevent_req_create(mem, &r, struct reading);
    if (!req) return NULL;
    struct permit *p = h->data;
    if (p && p->direct_only) {
        tevent_req_error(req, EOPNOTSUPP);
        return tevent_req_post(req, ev);
    }
    *r = (struct reading){ .handle = h, .file = f, .ev = ev, .buf = buf, .bytes = n,
                           .offset = off, .until = monotonic() + 48000000000U };
    start_read(ev, NULL, (struct timeval){0}, req);
    return tevent_req_is_in_progress(req) ? req : tevent_req_post(req, ev);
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
/* Asked once for each mount, because the kernel answers only between two syncs. */
static const uint8_t *filesystem(vfs_handle_struct *h, files_struct *f)
{
    struct btrfs_ioctl_fs_info_args info = {0};
    struct permit *p = own(h);
    struct stat st;
    char path[64];
    int fd, rc;
    if (!p || fstat(fsp_get_pathref_fd(f), &st)) return NULL;
    if (p->dev == st.st_dev) return p->fsid;
    snprintf(path, sizeof(path), "/proc/self/fd/%d", fsp_get_pathref_fd(f));
    fd = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) return NULL;
    rc = ioctl(fd, BTRFS_IOC_FS_INFO, &info);
    close(fd);
    if (rc) return NULL;
    memcpy(p->fsid, info.fsid, sizeof(p->fsid));
    p->dev = st.st_dev;
    return p->fsid;
}
static bool headroom(const uint8_t *id, uint64_t *left)
{
    uint64_t limit, used, reserved, flags;
    if (!id || !quota_value(id, "limit_flags", &flags) ||
        !(flags & BTRFS_QGROUP_LIMIT_MAX_RFER) ||
        !quota_value(id, "max_referenced", &limit) ||
        !quota_value(id, "referenced", &used) ||
        !quota_value(id, "rsv_data", &reserved)) return false;
    *left = used < limit && reserved < limit - used ? limit - used - reserved : 0;
    return true;
}

static uint64_t smart_disk_free(vfs_handle_struct *h, files_struct *f, uint64_t *bsize,
                                uint64_t *dfree, uint64_t *dsize)
{
    uint64_t result = SMB_VFS_NEXT_DISK_FREE(h, f, bsize, dfree, dsize);
    uint64_t left;
    if (result == (uint64_t)-1 || *bsize == 0 || !headroom(filesystem(h, f), &left))
        return result;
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
    .create_file_fn = smart_create, .openat_fn = smart_openat, .close_fn = smart_close, .pwrite_fn = smart_pwrite, .pread_fn = smart_pread,
    .mkdirat_fn = smart_mkdir, .renameat_fn = smart_rename, .unlinkat_fn = smart_unlink,
    .ftruncate_fn = smart_truncate, .fntimes_fn = smart_times, .fchmod_fn = smart_chmod,
    .disk_free_fn = smart_disk_free,
    .fallocate_fn = no_allocate, .recvfile_fn = no_recvfile,
    .offload_read_recv_fn = copy_key_recv,
    .offload_write_send_fn = copy_send, .offload_write_recv_fn = copy_recv,
};
NTSTATUS samba_init_module(TALLOC_CTX *ctx)
{
    return smb_register_vfs(SMB_VFS_INTERFACE_VERSION, "enzim_smart", &smart);
}
