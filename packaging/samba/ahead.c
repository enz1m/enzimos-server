/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "includes.h"
#include "smbd/smbd.h"
#include "ahead.h"
#include <linux/btrfs.h>
#include <linux/btrfs_tree.h>
#include <linux/fiemap.h>
#include <linux/fs.h>
#include <linux/ioprio.h>
#include <pthread.h>
#include <stdatomic.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/mman.h>

/* Btrfs reads a large file from one of its two copies only, and all disks wait
 * whenever it fetches the next checksums. So for a client that quickly reads a
 * large file from start to end, threads fetch the checksums early and large
 * pieces of the file from both copies. All of it only goes to the kernel's
 * cache. Samba reads the file as always. */

#define MIB ((off_t)1 << 20)
#define PIECE (16 * MIB)
#define PIECES 4
/* What Linux fetches at most for one request. */
#define STEP (2 * MIB)
/* What one disk still has to deliver at most, in steps. If a disk gets slow, a
 * folder can only be closed after that, and Linux by itself asks for more. */
#define LOAD 2
#define MOST_WIDTH 16
/* A disk that takes longer for that is in trouble or has enough to do for
 * others. Their saves and the checks of the folder must not wait for this. */
#define LATE 150000000U
#define REST 30000000000U
/* Btrfs splits a request that covers several disks. If the last part to arrive
 * is damaged and has no other copy, Linux 7.3 loses the error and gives zeros
 * for it, so no request goes past the end of a stripe. */
#define STRIPE (64 << 10)
#define SUMS (1024 * MIB)
/* A film is read more slowly, and needs none of this. */
#define ENOUGH (16 * MIB)
#define QUICK 800000000U
/* A client asks for several parts at once, and they arrive in any order. */
#define NEAR (32 * MIB)
#define IDLE 1
/* With more large files at once, all disks are busy anyway. */
#define TOGETHER 2
#define FREE_MEMORY (1024 * MIB)

struct helper {
    struct activity *pool;
    pthread_mutex_t lock;
    pthread_cond_t more;
    unsigned users, copies, width;
    int fd, drain;
    atomic_bool stop;
    bool striped;
    off_t size, start, done, sums;
};
struct job {
    struct helper *helper;
    /* Btrfs takes the copy by the number of the thread. */
    unsigned copy, tries;
};
struct follow {
    const files_struct *fsp;
    struct helper *helper;
    off_t high;
    size_t got;
    uint64_t since, quick;
};
static struct follow follows[8];
static unsigned replaced;
/* No new helpers before that. */
static _Atomic uint64_t rest;

/* Helpers that are there, that were told to stop, and that didn't in time. */
static pthread_mutex_t door = PTHREAD_MUTEX_INITIALIZER;
static unsigned present;

static uint64_t now_ns(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000U + t.tv_nsec;
}

/* One page on tmpfs per pool. These are scheduling hints only. Keep the
 * mapping while smbd lives, since a helper can outlive the share. */
struct hints {
    _Atomic uint64_t reader[128], saver[128], owner[128];
};
struct reader {
    struct reader *prev, *next;
    struct activity *pool;
    const files_struct *file;
    uint64_t until;
};
struct activity {
    struct hints *shared;
    struct reader *readers;
    /* Another file here was read moments ago. A client often keeps a file
     * open after copying it, so an open handle alone doesn't count. */
    _Atomic uint64_t shared_until;
    unsigned saving;
};
struct activity *ahead_pool(const char *path)
{
    static struct { uint64_t key; struct activity pool; } pools[32];
    const char prefix[] = "/srv/pools/";
    const char *name, *end;
    uint64_t key = 14695981039346656037ULL;
    char file[96];
    struct stat st;
    if (!path || strncmp(path, prefix, sizeof(prefix)-1)) return NULL;
    name = path + sizeof(prefix)-1;
    end = strchr(name, '/');
    if (!end || end == name) return NULL;
    /* A collision can only suppress optional reads. */
    while (name < end) key = (key ^ (unsigned char)*name++) * 1099511628211ULL;
    unsigned i;
    for (i = 0; i < ARRAY_SIZE(pools); i++) {
        if (!pools[i].pool.shared) break;
        if (pools[i].key == key) return &pools[i].pool;
    }
    if (i == ARRAY_SIZE(pools)) return NULL;
    snprintf(file, sizeof(file), "/run/enzimos-server-system/smart/%016" PRIx64 ".ahead", key);
    int fd = open(file, O_RDWR|O_CREAT|O_CLOEXEC|O_NOFOLLOW, 0600);
    if (fd < 0) return NULL;
    void *m = MAP_FAILED;
    if (!fstat(fd, &st) && S_ISREG(st.st_mode) && !st.st_uid && !(st.st_mode & 077) &&
        (st.st_size == 4096 || (!st.st_size && !ftruncate(fd, 4096))))
        m = mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (m == MAP_FAILED) return NULL;
    pools[i].key = key;
    pools[i].pool.shared = m;
    return &pools[i].pool;
}

/* Expire stale hints even after a crash. A second reader landing in the
 * same slot also holds off helpers, just like a save. */
void ahead_save(struct activity *a)
{
    if (a) atomic_store(&a->shared->saver[getpid() % 128], now_ns() + (a->saving ? 130000000000ULL : 10000000000ULL));
}
static int saved_hint(struct activity **a)
{
    (*a)->saving--;
    ahead_save(*a);
    return 0;
}
void ahead_pending(struct activity *a, TALLOC_CTX *req)
{
    if (!a || !req) return;
    struct activity **hint = talloc(req, struct activity *);
    if (!hint) { ahead_save(a); return; }
    *hint = a;
    a->saving++;
    ahead_save(a);
    talloc_set_destructor(hint, saved_hint);
}

static bool quiet(struct activity *a)
{
    if (!a) return false;
    unsigned slot = getpid() % 128;
    uint64_t now = now_ns();
    if (a->shared_until > now) return false;
    for (unsigned i = 0; i < 128; i++)
        if (atomic_load_explicit(&a->shared->saver[i], memory_order_relaxed) > now ||
            (i != slot && atomic_load_explicit(&a->shared->reader[i], memory_order_relaxed) > now))
            return false;
    return true;
}

/* Called with the lock, and gives it back. */
static void leave(struct helper *h)
{
    bool last = --h->users == 0;
    pthread_mutex_unlock(&h->lock);
    if (!last)
        return;
    close(h->fd);
    close(h->drain);
    pthread_cond_destroy(&h->more);
    pthread_mutex_destroy(&h->lock);
    free(h);
    pthread_mutex_lock(&door);
    present--;
    pthread_mutex_unlock(&door);
}

/* False once nobody reads on. */
static bool wait_for_more(struct helper *h)
{
    off_t done = h->done, sums = h->sums;
    struct timespec until;
    clock_gettime(CLOCK_MONOTONIC, &until);
    until.tv_sec += IDLE;
    while (!h->stop && h->done == done && h->sums == sums)
        if (pthread_cond_clockwait(&h->more, &h->lock, CLOCK_MONOTONIC, &until) == ETIMEDOUT)
            h->stop = true;
    return !h->stop;
}

static bool start_thread(void *(*run)(void *), struct helper *h, unsigned copy, unsigned tries)
{
    struct job *job = malloc(sizeof(*job));
    pthread_attr_t attr;
    sigset_t all, before;
    pthread_t thread;
    bool ok;
    if (job == NULL)
        return false;
    *job = (struct job){ .helper = h, .copy = copy, .tries = tries };
    /* Samba handles its signals on the main thread. */
    sigfillset(&all);
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    pthread_attr_setstacksize(&attr, 128 << 10);
    pthread_sigmask(SIG_BLOCK, &all, &before);
    ok = pthread_create(&thread, &attr, run, job) == 0;
    pthread_sigmask(SIG_SETMASK, &before, NULL);
    pthread_attr_destroy(&attr);
    if (!ok)
        free(job);
    return ok;
}

static void fetch(const struct helper *h, off_t from, off_t end)
{
    struct { struct fiemap map; struct fiemap_extent extents[32]; } m;
    if (h->stop || !quiet(h->pool)) return;
    if (!h->striped) {
        posix_fadvise(h->fd, from, end - from, POSIX_FADV_WILLNEED);
        return;
    }
    while (from < end && !h->stop && quiet(h->pool)) {
        const struct fiemap_extent *e = m.extents;
        m.map = (struct fiemap){ .fm_start = from, .fm_length = end - from,
                                 .fm_extent_count = ARRAY_SIZE(m.extents) };
        if (ioctl(h->fd, FS_IOC_FIEMAP, &m.map) != 0 || m.map.fm_mapped_extents == 0)
            return;
        for (uint32_t i = 0; i < m.map.fm_mapped_extents; i++, e++) {
            off_t last = MIN((off_t)(e->fe_logical + e->fe_length), end);
            /* The rest is read as if there were no helper. */
            if (e->fe_flags & ~(FIEMAP_EXTENT_LAST | FIEMAP_EXTENT_SHARED)) {
                from = last;
                continue;
            }
            from = MAX(from, (off_t)e->fe_logical);
            while (from < last && !h->stop && quiet(h->pool)) {
                off_t place = e->fe_physical + from - e->fe_logical;
                off_t bytes = MIN(STRIPE - place % STRIPE, last - from);
                posix_fadvise(h->fd, from, bytes, POSIX_FADV_WILLNEED);
                from += bytes;
            }
        }
        if (e[-1].fe_flags & FIEMAP_EXTENT_LAST)
            return;
    }
}

/* Whether what was asked for before this came, from each disk. False if it
 * doesn't come. A damaged block doesn't, and the client's own read then deals
 * with that. */
static bool arrived(struct helper *h, off_t end)
{
    uint64_t since = now_ns();
    char byte;
    struct iovec to = { .iov_base = &byte, .iov_len = 1 };
    for (off_t at = end - 1, disk = 0; disk < h->width && at >= 0; disk++, at -= STRIPE)
        while (!h->stop && quiet(h->pool) && preadv2(h->fd, &to, 1, at, RWF_NOWAIT) != 1) {
            if (now_ns() - since > LATE) {
                rest = now_ns() + REST;
                h->stop = true;
            } else
                usleep(1000);
        }
    return !h->stop;
}

static void *fetch_pieces(void *data)
{
    struct job job = *(struct job *)data;
    struct helper *h = job.helper;
    off_t piece = h->start / PIECE + job.copy, asked[LOAD * MOST_WIDTH];
    unsigned steps = 0, load = LOAD * h->width;
    free(data);
    if ((unsigned)syscall(SYS_gettid) % h->copies != job.copy && job.tries > 0 &&
        start_thread(fetch_pieces, h, job.copy, job.tries - 1))
        return NULL;
    pthread_mutex_lock(&h->lock);
    for (; !h->stop && piece * PIECE < h->size; piece += h->copies) {
        off_t from = piece * PIECE, end = MIN(from + PIECE, h->size);
        while (from >= (h->done / PIECE + PIECES) * PIECE || end > h->sums)
            if (!wait_for_more(h))
                goto over;
        for (; from < end && !h->stop; from += STEP) {
            off_t *last = &asked[steps % load];
            pthread_mutex_unlock(&h->lock);
            if (!quiet(h->pool)) h->stop = true;
            else if (steps++ < load || arrived(h, *last))
                fetch(h, from, MIN(from + STEP, end));
            *last = MIN(from + STEP, end);
            pthread_mutex_lock(&h->lock);
        }
    }
over:
    leave(h);
    return NULL;
}

/* The most data that one item with checksums is for. */
#define ITEM (16U << 20)

/* A search in the checksums reads them into the kernel's cache. */
static void fetch_sums_of(const struct helper *h, uint64_t from, uint64_t end)
{
    /* For one item, so that a request reads little and is soon over. */
    static const size_t room = 20 << 10;
    struct btrfs_ioctl_search_args_v2 *args = malloc(sizeof(*args) + room);
    /* One item starts up to this far before the first block. */
    from -= MIN(from, ITEM);
    while (args != NULL && from < end && !h->stop && quiet(h->pool)) {
        struct btrfs_ioctl_search_header item;
        const char *at = (const char *)args->buf;
        args->key = (struct btrfs_ioctl_search_key){
            .tree_id = BTRFS_CSUM_TREE_OBJECTID,
            .min_objectid = BTRFS_EXTENT_CSUM_OBJECTID, .max_objectid = BTRFS_EXTENT_CSUM_OBJECTID,
            .min_type = BTRFS_EXTENT_CSUM_KEY, .max_type = BTRFS_EXTENT_CSUM_KEY,
            .min_offset = from, .max_offset = end - 1,
            .max_transid = UINT64_MAX, .nr_items = UINT32_MAX,
        };
        args->buf_size = room;
        if (ioctl(h->fd, BTRFS_IOC_TREE_SEARCH_V2, args) != 0 || args->key.nr_items == 0)
            break;
        for (uint32_t i = 0; i < args->key.nr_items; i++) {
            memcpy(&item, at, sizeof(item));
            at += sizeof(item) + item.len;
        }
        from = item.offset + 1;
    }
    free(args);
}

struct range {
    uint64_t from, end;
};

static int by_place(const void *a, const void *b)
{
    const struct range *x = a, *y = b;
    return (x->from > y->from) - (x->from < y->from);
}

/* Returns up to where it came. A file in many parts takes several rounds, so
 * that the data can follow. */
static off_t fetch_sums(const struct helper *h, off_t from, off_t end)
{
    enum { MOST = 512 };
    struct fiemap *map = malloc(sizeof(*map) + MOST * sizeof(map->fm_extents[0]));
    struct range *parts = malloc(MOST * sizeof(*parts));
    const struct fiemap_extent *e = NULL;
    unsigned count = 0;
    if (map == NULL || parts == NULL)
        goto over;
    *map = (struct fiemap){ .fm_start = from, .fm_length = end - from, .fm_extent_count = MOST };
    if (h->stop || !quiet(h->pool) || ioctl(h->fd, FS_IOC_FIEMAP, map) != 0 || map->fm_mapped_extents == 0)
        goto over;
    for (uint32_t i = 0; i < map->fm_mapped_extents; i++) {
        uint64_t first, last;
        e = &map->fm_extents[i];
        if (e->fe_flags & (FIEMAP_EXTENT_UNKNOWN | FIEMAP_EXTENT_DELALLOC |
                           FIEMAP_EXTENT_DATA_INLINE | FIEMAP_EXTENT_UNWRITTEN) ||
            (h->striped && (e->fe_flags & FIEMAP_EXTENT_ENCODED)))
            continue;
        first = MAX(e->fe_logical, (uint64_t)from);
        last = MIN(e->fe_logical + e->fe_length, (uint64_t)end);
        if (first < last)
            parts[count++] = (struct range){ e->fe_physical + first - e->fe_logical,
                                             e->fe_physical + last - e->fe_logical };
    }
    if (!(e->fe_flags & FIEMAP_EXTENT_LAST))
        end = MIN(end, (off_t)(e->fe_logical + e->fe_length));
    qsort(parts, count, sizeof(*parts), by_place);
    for (unsigned i = 0, next; i < count; i = next) {
        uint64_t last = parts[i].end;
        for (next = i + 1; next < count && parts[next].from <= last + ITEM; next++)
            last = MAX(last, parts[next].end);
        fetch_sums_of(h, parts[i].from, last);
    }
over:
    free(parts);
    free(map);
    return end;
}

static void *fetch_all_sums(void *data)
{
    struct helper *h = ((struct job *)data)->helper;
    off_t from = h->start;
    /* Only root may search there. This is for this thread alone, and what it
     * finds goes nowhere. The few small reads go before the large ones. */
    bool able = syscall(SYS_setresuid, -1, 0, -1) == 0;
    free(data);
    if (able)
        syscall(SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, IOPRIO_PRIO_VALUE(IOPRIO_CLASS_RT, 4));
    pthread_mutex_lock(&h->lock);
    while (!h->stop && from < h->size) {
        off_t end = able ? MIN(from + SUMS, h->size) : h->size;
        if (from > h->done + SUMS / 2) {
            wait_for_more(h);
            continue;
        }
        pthread_mutex_unlock(&h->lock);
        if (able)
            end = fetch_sums(h, from, end);
        pthread_mutex_lock(&h->lock);
        h->sums = from = end;
        pthread_cond_broadcast(&h->more);
    }
    leave(h);
    return NULL;
}

/* Whether Btrfs itself spreads the files over several disks. */
static bool several_disks(int fd, bool *striped, unsigned *copies)
{
    struct { struct btrfs_ioctl_space_args args; struct btrfs_ioctl_space_info spaces[16]; } s = {
        .args.space_slots = 16
    };
    bool several = false;
    if (ioctl(fd, BTRFS_IOC_SPACE_INFO, &s) != 0)
        return false;
    for (uint64_t i = 0; i < MIN(s.args.total_spaces, 16); i++) {
        if (!(s.args.spaces[i].flags & BTRFS_BLOCK_GROUP_DATA))
            continue;
        *striped |= s.args.spaces[i].flags & (BTRFS_BLOCK_GROUP_RAID0 | BTRFS_BLOCK_GROUP_RAID10);
        if (!(s.args.spaces[i].flags & (BTRFS_BLOCK_GROUP_RAID1 | BTRFS_BLOCK_GROUP_RAID10)))
            *copies = 1;
        several = *striped || *copies == 2;
        if (!several)
            break;
    }
    return several;
}

static bool enough_memory(void)
{
    char line[128];
    unsigned long long kib = 0;
    FILE *f = fopen("/proc/meminfo", "re");
    if (f == NULL)
        return false;
    while (fgets(line, sizeof(line), f) != NULL && sscanf(line, "MemAvailable: %llu", &kib) != 1)
        ;
    fclose(f);
    return kib >= FREE_MEMORY / 1024;
}

static void start(struct follow *f, struct activity *a)
{
    int fd = fsp_get_io_fd(f->fsp);
    struct helper *h;
    struct stat st;
    struct btrfs_ioctl_fs_info_args disks = {0};
    bool striped = false, room;
    unsigned copies = 2;
    pthread_mutex_lock(&door);
    room = present < TOGETHER;
    pthread_mutex_unlock(&door);
    if (!room || now_ns() < rest || fstat(fd, &st) != 0 || st.st_size - f->high < PIECES * PIECE ||
        !several_disks(fd, &striped, &copies) || ioctl(fd, BTRFS_IOC_FS_INFO, &disks) != 0 ||
        !enough_memory() || (h = calloc(1, sizeof(*h))) == NULL)
        return;
    h->drain = ahead_drain(f->fsp);
    if (h->drain < 0) { free(h); return; }
    h->fd = fcntl(fd, F_DUPFD_CLOEXEC, 0);
    if (h->fd < 0) {
        close(h->drain);
        free(h);
        return;
    }
    pthread_mutex_init(&h->lock, NULL);
    pthread_cond_init(&h->more, NULL);
    h->pool = a;
    h->size = st.st_size;
    h->striped = striped;
    h->copies = copies;
    h->width = striped ? MIN(MAX(disks.num_devices / copies, 1), MOST_WIDTH) : 1;
    h->start = h->sums = h->done = f->high;
    h->users = 2 + copies;
    pthread_mutex_lock(&door);
    present++;
    pthread_mutex_unlock(&door);
    pthread_mutex_lock(&h->lock);
    if (!start_thread(fetch_all_sums, h, 0, 0)) {
        h->stop = true;
        h->users--;
    }
    for (unsigned copy = 0; copy < copies; copy++)
        if (h->stop || !start_thread(fetch_pieces, h, copy, 8)) {
            h->stop = true;
            h->users--;
        }
    pthread_mutex_unlock(&h->lock);
    f->helper = h;
    /* Linux would fetch the same again, all from one copy. */
    posix_fadvise(fd, 0, 0, POSIX_FADV_RANDOM);
}

static void stop(struct follow *f)
{
    struct helper *h = f->helper;
    if (h == NULL)
        return;
    f->helper = NULL;
    pthread_mutex_lock(&h->lock);
    h->stop = true;
    pthread_cond_broadcast(&h->more);
    leave(h);
    posix_fadvise(fsp_get_io_fd(f->fsp), 0, 0, POSIX_FADV_NORMAL);
}

static int reader_gone(struct reader *r)
{
    DLIST_REMOVE(r->pool->readers, r);
    return 0;
}
void ahead_reader(struct activity *a, files_struct *file)
{
    if (a) {
        struct reader *r;
        uint64_t now = now_ns(), others = 0;
        for (r = a->readers; r; r = r->next)
            if (r->file != file) others = MAX(others, r->until);
        for (r = a->readers; r && r->file != file; r = r->next);
        if (!r) {
            r = talloc_zero(file, struct reader);
            if (!r) { ahead_save(a); return; }
            r->file = file;
            r->pool = a;
            DLIST_ADD(a->readers, r);
            talloc_set_destructor(r, reader_gone);
        }
        r->until = now + 3000000000ULL;
        if (others > now) {
            a->shared_until = others;
            for (unsigned i = 0; i < ARRAY_SIZE(follows); i++)
                if (follows[i].helper && follows[i].helper->pool == a) stop(&follows[i]);
        }
        unsigned slot = getpid() % 128;
        uint64_t owner = atomic_exchange(&a->shared->owner[slot], getpid());
        if (owner != (uint64_t)getpid() && atomic_load(&a->shared->reader[slot]) > now) ahead_save(a);
        atomic_store(&a->shared->reader[slot], r->until);
    }
}
static struct follow *find(const files_struct *fsp)
{
    for (unsigned i = 0; i < ARRAY_SIZE(follows); i++)
        if (follows[i].fsp == fsp)
            return &follows[i];
    return NULL;
}

static bool room_for(uint64_t now)
{
    unsigned quick = 0;
    for (unsigned i = 0; i < ARRAY_SIZE(follows); i++)
        quick += follows[i].quick && now - follows[i].quick < 2U * QUICK;
    return quick <= TOGETHER;
}

void ahead_read(files_struct *fsp, off_t offset, size_t bytes, struct activity *a)
{
    struct follow *f = find(fsp);
    off_t end = offset + bytes;
    if (!quiet(a) || now_ns() < rest) {
        if (f != NULL) {
            stop(f);
            f->quick = f->got = 0;
            f->high = -1;
        }
        return;
    }
    if (f == NULL) {
        if (fsp->fsp_name->st.st_ex_size < ENOUGH + PIECES * PIECE)
            return;
        f = &follows[replaced++ % ARRAY_SIZE(follows)];
        stop(f);
        *f = (struct follow){ .fsp = fsp, .high = -1 };
    }
    if (f->high < 0 || offset > f->high + NEAR || end < f->high - NEAR) {
        stop(f);
        f->got = 0;
        f->quick = 0;
        f->high = offset;
    }
    if (f->got == 0)
        f->since = now_ns();
    /* Only what the client didn't read before. */
    if (end > f->high) {
        f->got += MIN((size_t)(end - f->high), bytes);
        f->high = end;
    }
    if (f->got >= ENOUGH) {
        uint64_t now = now_ns();
        /* By the second time, files that began together know of each other. */
        bool again = f->quick != 0;
        f->quick = now - f->since < QUICK ? now : 0;
        f->got = 0;
        if (f->quick && !room_for(now))
            for (unsigned i = 0; i < ARRAY_SIZE(follows); i++)
                stop(&follows[i]);
        else if (f->quick && again && f->helper == NULL)
            start(f, a);
    }
    if (f->helper != NULL) {
        bool over;
        pthread_mutex_lock(&f->helper->lock);
        f->helper->done = f->high;
        /* Or they came to what was the end, and the file grew. */
        over = f->helper->stop || f->helper->users == 1;
        pthread_cond_broadcast(&f->helper->more);
        pthread_mutex_unlock(&f->helper->lock);
        if (over)
            stop(f);
    }
}

void ahead_closed(const files_struct *fsp)
{
    struct follow *f = find(fsp);
    if (f == NULL)
        return;
    stop(f);
    *f = (struct follow){0};
}
