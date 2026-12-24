/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "includes.h"
#include "smbd/smbd.h"
#include <dirent.h>
#if SMB_VFS_INTERFACE_VERSION != 53
#error "enzim_list needs the Samba 4.25 VFS interface"
#endif

/* Samba shows a folder it cannot read as empty, and a client that mirrors it
 * then deletes its own copy. Refuse to open such a folder instead. */
static bool readable(int fd)
{
    _Alignas(struct dirent64) char entries[1024];
    ssize_t length;
    while ((length = getdents64(fd, entries, sizeof(entries))) > 0) {
        for (ssize_t at = 0; at < length;) {
            struct dirent64 *entry = (struct dirent64 *)(entries + at);
            /* These two come without a look at the disk. */
            if (!ISDOT(entry->d_name) && !ISDOTDOT(entry->d_name)) {
                struct stat st;
                /* Samba leaves out what it can't look at. */
                if (fstatat(fd, entry->d_name, &st, AT_SYMLINK_NOFOLLOW) != 0 && errno == EIO)
                    return false;
                return lseek(fd, 0, SEEK_SET) == 0;
            }
            at += entry->d_reclen;
        }
    }
    return length == 0 && lseek(fd, 0, SEEK_SET) == 0;
}

static DIR *list_fdopendir(vfs_handle_struct *handle, files_struct *fsp,
                           const char *mask, uint32_t attributes)
{
    if (!readable(fsp_get_io_fd(fsp)))
        return NULL;
    return SMB_VFS_NEXT_FDOPENDIR(handle, fsp, mask, attributes);
}

static struct vfs_fn_pointers list = {
    .fdopendir_fn = list_fdopendir,
};

NTSTATUS samba_init_module(TALLOC_CTX *ctx)
{
    return smb_register_vfs(SMB_VFS_INTERFACE_VERSION, "enzim_list", &list);
}
