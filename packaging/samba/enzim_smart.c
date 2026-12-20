/* Smart-only synchronous Samba VFS filter. No SMB dispatch or reply hooks. */
#include "includes.h"
#include "system/filesys.h"
#include "smbd/smbd.h"
#include "lib/param/loadparm.h"
#include "auth.h"
#include "../libcli/security/security.h"
#include <sys/un.h>
#include <dirent.h>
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

static int admit(vfs_handle_struct *h, bool edit, size_t bytes)
{
    const struct auth_session_info *info = h->conn->session_info;
    const char *folder = lp_parm_const_string(SNUM(h->conn), "enzimos", "folder", NULL);
    struct dom_sid_buf sid;
    char line[384], response;
    int fd, n;
    if (!folder || strlen(folder) != 32 || strspn(folder,"0123456789abcdef") != 32 ||
        !info || !info->unix_token || !info->security_token ||
        info->security_token->num_sids < 1 || info->unix_token->uid == 0 ||
        info->unix_token->uid != geteuid()) {
        errno = EACCES;
        return -1;
    }
    n = snprintf(line, sizeof(line), "%s %s %"PRIu64" %ju %s 1 %u %zu\n",
                 bytes ? "SPW" : "SP1", folder, h->conn->vuid,
                 (uintmax_t)info->unix_token->uid,
                 dom_sid_str_buf(&info->security_token->sids[0], &sid),
                 edit ? 1u : 0u, bytes);
    if (n <= 0 || (size_t)n >= sizeof(line) || (fd = smart_connect()) < 0) {
        errno = EIO;
        return -1;
    }
    response = smart_exchange(fd, line);
    if (response == 'A') return fd;
    close(fd);
    errno = response == 'F' ? ENOSPC : response == 'B' ? EBUSY : EACCES;
    return -1;
}

/* Keep the reservation through the broker's filesystem barrier even on
 * partial or failed I/O. Samba owns reply delivery after this callback. */
static bool complete(int fd)
{
    int saved = errno;
    char result = smart_exchange(fd, "DONE\n");
    close(fd);
    errno = result == 'V' ? saved : EIO;
    return result == 'V';
}

#define GUARDED(edit, size, call) do { \
    int permit = admit(h, edit, size); \
    if (permit < 0) return -1; \
    ssize_t result = (call); \
    return complete(permit) ? result : -1; \
} while (0)

static int smart_openat(vfs_handle_struct *h, const files_struct *dir,
        const struct smb_filename *name, files_struct *fsp, const struct vfs_open_how *how)
{
    if (!(how->flags & (O_CREAT | O_TRUNC | O_WRONLY | O_RDWR)))
        return SMB_VFS_NEXT_OPENAT(h, dir, name, fsp, how);
    int permit = admit(h, true, (how->flags & O_TRUNC) ? (128U << 10) : 0);
    if (permit < 0) return -1;
    int fd = SMB_VFS_NEXT_OPENAT(h, dir, name, fsp, how);
    if (complete(permit)) return fd;
    if (fd >= 0) close(fd);
    errno = EIO;
    return -1;
}
static ssize_t smart_pwrite(vfs_handle_struct *h, files_struct *f, const void *buf, size_t n, off_t off)
{
    GUARDED(true, n, SMB_VFS_NEXT_PWRITE(h, f, buf, n, off));
}
static ssize_t smart_pread(vfs_handle_struct *h, files_struct *f, void *buf, size_t n, off_t off)
{
    GUARDED(false, 0, SMB_VFS_NEXT_PREAD(h, f, buf, n, off));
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
    GUARDED(true, 0, checked_mkdir(h, dir, name, mode));
}
static int smart_rename(vfs_handle_struct *h, files_struct *src, const struct smb_filename *a,
        files_struct *dst, const struct smb_filename *b, const struct vfs_rename_how *how)
{
    GUARDED(true, 0, checked_rename(h, src, a, dst, b, how));
}
static int smart_unlink(vfs_handle_struct *h, files_struct *dir, const struct smb_filename *name, int flags)
{
    GUARDED(true, 0, SMB_VFS_NEXT_UNLINKAT(h, dir, name, flags));
}
static int smart_truncate(vfs_handle_struct *h, files_struct *f, off_t size)
{
    /* Charge a full compression cluster even for a one-byte tail. */
    GUARDED(true, 128U << 10, SMB_VFS_NEXT_FTRUNCATE(h, f, size));
}
static int smart_times(vfs_handle_struct *h, files_struct *f, struct smb_file_time *ft)
{
    GUARDED(true, 0, SMB_VFS_NEXT_FNTIMES(h, f, ft));
}
/* Samba translates DOS attribute updates through the owning group's
 * permissions. Smart leaves that group empty and uses the POSIX mask for
 * named users. Keep an existing managed mask when only its read bit would
 * be lost. Never grant a bit that is absent on the pinned inode. */
static int apply_mode(vfs_handle_struct *h, files_struct *f, mode_t mode)
{
    struct stat st;
    if (fstat(fsp_get_pathref_fd(f), &st) < 0) return -1;
    mode_t managed = S_ISDIR(st.st_mode) ? 0770 : 0660;
    if ((st.st_mode & 07777) == managed &&
        (mode & 07777) == (managed & ~S_IRGRP)) return 0;
    return SMB_VFS_NEXT_FCHMOD(h, f, mode);
}

static int smart_chmod(vfs_handle_struct *h, files_struct *f, mode_t mode)
{
    GUARDED(true, 0, apply_mode(h, f, mode));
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

/* Keep asynchronous entry points on the same bounded path even when a
 * client or future Samba configuration requests asynchronous execution. */
struct io_result { ssize_t count; int error; };
static struct tevent_req *write_send(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, files_struct *f, const void *buf, size_t n, off_t off)
{
    struct io_result *state;
    struct tevent_req *req = tevent_req_create(mem, &state, struct io_result);
    if (!req) return NULL;
    state->count = smart_pwrite(h, f, buf, n, off);
    state->error = state->count < 0 ? errno : 0;
    tevent_req_done(req);
    return tevent_req_post(req, ev);
}
static struct tevent_req *read_send(vfs_handle_struct *h, TALLOC_CTX *mem,
        struct tevent_context *ev, files_struct *f, void *buf, size_t n, off_t off)
{
    struct io_result *state;
    struct tevent_req *req = tevent_req_create(mem, &state, struct io_result);
    if (!req) return NULL;
    state->count = smart_pread(h, f, buf, n, off);
    state->error = state->count < 0 ? errno : 0;
    tevent_req_done(req);
    return tevent_req_post(req, ev);
}
static ssize_t io_recv(struct tevent_req *req, struct vfs_aio_state *aio)
{
    struct io_result *state = tevent_req_data(req, struct io_result);
    ssize_t count = state->count;
    *aio = (struct vfs_aio_state){ .error = state->error };
    tevent_req_received(req);
    return count;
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
    .pwrite_send_fn = write_send, .pwrite_recv_fn = io_recv,
    .pread_send_fn = read_send, .pread_recv_fn = io_recv,
    .linkat_fn = no_link, .symlinkat_fn = no_symlink, .mknodat_fn = no_node,
    .fsetxattr_fn = no_setxattr, .fremovexattr_fn = no_removexattr,
    .fchown_fn = no_chown, .lchown_fn = no_lchown, .fset_nt_acl_fn = no_nt_acl,
    .sys_acl_set_fd_fn = no_acl, .sys_acl_delete_def_fd_fn = no_delete_acl,
    .openat_fn = smart_openat, .pwrite_fn = smart_pwrite, .pread_fn = smart_pread,
    .mkdirat_fn = smart_mkdir, .renameat_fn = smart_rename, .unlinkat_fn = smart_unlink,
    .ftruncate_fn = smart_truncate, .fntimes_fn = smart_times, .fchmod_fn = smart_chmod,
    .fallocate_fn = no_allocate, .recvfile_fn = no_recvfile,
    .offload_write_send_fn = no_copy, .offload_write_recv_fn = no_copy_recv,
};
NTSTATUS samba_init_module(TALLOC_CTX *ctx)
{
    return smb_register_vfs(SMB_VFS_INTERFACE_VERSION, "enzim_smart", &smart);
}
