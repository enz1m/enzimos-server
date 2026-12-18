/* Included only at the pinned SMB2 dispatch site. Classic trees never
 * contact the service. A Smart tree cannot use a cached authorization. */
#include "auth.h"
#include "../libcli/security/security.h"
#include <sys/un.h>

struct smart_request {
    int fd;
    struct smbXsrv_tcon *tree;
    struct smbXsrv_session *session;
};

static int smart_release(struct smart_request *s)
{
    if (s->fd >= 0) {
        close(s->fd);
    }
    return 0;
}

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

static NTSTATUS smart_admit(struct smbd_smb2_request *req)
{
    const struct auth_session_info *info;
    struct dom_sid_buf sid;
    struct smart_request *s;
    const char *folder;
    uint64_t payload = 0;
    unsigned int ops = 0, edits = 0;
    bool write_data = false;
    int i, n;
    char line[384];
    char response;

    if (req->smart != NULL) {
        if (req->tcon != req->smart->tree || req->session != req->smart->session) {
            return NT_STATUS_ACCESS_DENIED;
        }
        return NT_STATUS_OK;
    }
    if (req->tcon == NULL || req->tcon->compat == NULL) {
        return NT_STATUS_NETWORK_NAME_DELETED;
    }
    folder = lp_parm_const_string(SNUM(req->tcon->compat), "enzimos", "folder", NULL);
    if (folder == NULL) {
        return NT_STATUS_OK;
    }
    if (strlen(folder) != 32 || strspn(folder, "0123456789abcdef") != 32 ||
        req->session == NULL || req->session->global == NULL) {
        return NT_STATUS_ACCESS_DENIED;
    }
    info = req->session->global->auth_session_info;
    if (info == NULL || info->unix_token == NULL || info->security_token == NULL ||
        info->security_token->num_sids < 1 || info->unix_token->uid == 0) {
        return NT_STATUS_ACCESS_DENIED;
    }

    /* Reserve the entire remaining compound before the first side effect.
     * Each subsequent command is checked for the same tree and session. */
    for (i = req->current_idx; i < req->in.vector_count; i += SMBD_SMB2_NUM_IOV_PER_REQ) {
        const struct iovec *hdr = SMBD_SMB2_IDX_HDR_IOV(req,in,i);
        const struct iovec *body = SMBD_SMB2_IDX_BODY_IOV(req,in,i);
        const struct iovec *dyn = SMBD_SMB2_IDX_DYN_IOV(req,in,i);
        const uint8_t *h = hdr->iov_base;
        const uint8_t *b = body->iov_base;
        if (++ops > 16 || hdr->iov_len < SMB2_HDR_BODY ||
            (IVAL(h, SMB2_HDR_FLAGS) & SMB2_HDR_FLAG_REPLAY_OPERATION)) {
            return NT_STATUS_NOT_SUPPORTED;
        }
        switch (SVAL(h, SMB2_HDR_OPCODE)) {
        case SMB2_OP_CREATE:
            if (body->iov_len < 56) {
                return NT_STATUS_INVALID_PARAMETER;
            }
            if (IVAL(b, 0x24) != FILE_OPEN ||
                (IVAL(b, 0x28) & FILE_DELETE_ON_CLOSE) ||
                (IVAL(b, 0x18) & (SEC_FILE_WRITE_DATA | SEC_FILE_APPEND_DATA |
                                  SEC_STD_DELETE | SEC_FILE_WRITE_ATTRIBUTE |
                                  SEC_FILE_WRITE_EA | SEC_GENERIC_WRITE | SEC_GENERIC_ALL))) {
                edits++;
            }
            break;
        case SMB2_OP_WRITE:
            write_data = true;
            if (body->iov_len < 48 || IVAL(b, 4) > dyn->iov_len) {
                return NT_STATUS_INVALID_PARAMETER;
            }
            payload += IVAL(b, 4);
            edits++;
            break;
        case SMB2_OP_SETINFO:
            if (body->iov_len < 32 || CVAL(b, 2) != 1) {
                return NT_STATUS_NOT_SUPPORTED;
            }
            /* Basic information, rename, disposition and end of file. */
            switch (CVAL(b, 3)) {
            case 4: case 10: case 13: case 20: break;
            default: return NT_STATUS_NOT_SUPPORTED;
            }
            payload += dyn->iov_len;
            edits++;
            break;
        case SMB2_OP_READ: case SMB2_OP_CLOSE: case SMB2_OP_FLUSH:
        case SMB2_OP_QUERY_DIRECTORY: case SMB2_OP_GETINFO:
        case SMB2_OP_TDIS:
            break;
        default:
            return NT_STATUS_NOT_SUPPORTED;
        }
        if (payload > 8 * 1024 * 1024) {
            return NT_STATUS_INVALID_PARAMETER;
        }
    }
    n = snprintf(line, sizeof(line), "%s %s %"PRIu64" %ju %s %u %u %"PRIu64"\n",
                 (ops == 1 && write_data) ? "SPW" : "SP1",
                 folder, req->session->global->session_wire_id,
                 (uintmax_t)info->unix_token->uid,
                 dom_sid_str_buf(&info->security_token->sids[0], &sid),
                 ops, edits, payload);
    if (n <= 0 || (size_t)n >= sizeof(line)) {
        return NT_STATUS_ACCESS_DENIED;
    }
    s = talloc_zero(req, struct smart_request);
    if (!s) {
        return NT_STATUS_NO_MEMORY;
    }
    s->fd = smart_connect();
    talloc_set_destructor(s, smart_release);
    if (s->fd < 0) {
        TALLOC_FREE(s);
        return NT_STATUS_DEVICE_NOT_READY;
    }
    response = smart_exchange(s->fd, line);
    if (response != 'A') {
        TALLOC_FREE(s);
        if (response == 'F') return NT_STATUS_DISK_FULL;
        if (response == 'B') return NT_STATUS_DEVICE_BUSY;
        return NT_STATUS_ACCESS_DENIED;
    }
    s->tree = req->tcon;
    s->session = req->session;
    req->smart = s;
    return NT_STATUS_OK;
}

static bool smart_complete(struct smbd_smb2_request *req)
{
    return req->smart == NULL || smart_exchange(req->smart->fd, "DONE\n") == 'Q';
}
