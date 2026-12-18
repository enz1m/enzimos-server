"""Install the Smart request hook only into the audited Samba 4.25.3 sources."""
from pathlib import Path
from hashlib import sha256
import sys

root = Path(sys.argv[1]) / "source3/smbd"
source = root / "smb2_server.c"
header = root / "globals.h"
hook = Path(__file__).with_name("smart.inc").read_bytes()


def checked(path, digest):
    data = path.read_bytes()
    if sha256(data).hexdigest() != digest:
        raise SystemExit(f"unverified Samba source: {path}")
    return data.decode()


def insert(data, anchor, before="", after=""):
    if data.count(anchor) != 1:
        raise SystemExit(f"ambiguous insertion point: {anchor}")
    return data.replace(anchor, before + anchor + after)


suffix = '\n\tstruct smart_request *smart;'
base = checked(header, '1387bc5e70659afe8acba06d5c7835325a3cb7e3c9d738cb8a1da37cf5f331af')
base = insert(base, 'uint8_t _body[0x58];\n\t} out;', after=suffix)
text = checked(source, 'a6eb8f64269868799e802cb565e4401b79c6d1737fe17f7bff00497815def979')
text = insert(text, 'NTSTATUS smbd_smb2_request_dispatch(struct smbd_smb2_request *req)\n{',
              before='#include "smart.inc"\n\n')
text = insert(text, '#define _INBYTES(_r)', before="""\tif (call->need_tcon) {
        status = smart_admit(req);
        if (!NT_STATUS_IS_OK(status)) {
            return smbd_smb2_request_error(req, status);
        }
    }

""")
text = insert(text, 'if (req->async_internal || defer_time == 0)', before='if (req->smart != NULL) { return NT_STATUS_OK; }\n\t')
text = insert(text, 'DLIST_ADD_END(xconn->smb2.send_queue, &req->queue_entry);',
              before='if (!smart_complete(req)) { return NT_STATUS_IO_DEVICE_ERROR; }\n\t',
              after="""
    if (req->smart != NULL) {
        if (send(req->smart->fd, "K", 1, MSG_NOSIGNAL | MSG_DONTWAIT) != 1) {
            DLIST_REMOVE(xconn->smb2.send_queue, &req->queue_entry);
            return NT_STATUS_IO_DEVICE_ERROR;
        }
        TALLOC_FREE(req->smart);
    }""")
(root / "smart.inc").write_bytes(hook)
header.write_text(base)
source.write_text(text)
