/* SPDX-License-Identifier: GPL-3.0-or-later */
/* Exercise the callbacks even when negotiation blocks POSIX requests. */
#include "enzim_smart.c"

/* Nobody waits here, and the check runs without Samba's libraries. */
bool tevent_req_is_in_progress(struct tevent_req *req) { return true; }
void _tevent_req_done(struct tevent_req *req, const char *location) {}
bool _tevent_req_error(struct tevent_req *req, uint64_t error, const char *location) { return true; }

int main(void)
{
    if (!batch_dir("a/.files-app-stage.batch.1") || batch_dir(".files-app-stage.batch.1/a") ||
        batch_dir("a/.files-app-stage.1")) return 14;
    mode_t modes[] = { 0620, 0600, 0777, 0700, 0730 };
    for (size_t i = 0; i < ARRAY_SIZE(modes); i++) {
        errno = 0;
        if (smart_chmod(NULL, NULL, modes[i]) != -1 || errno != EPERM) return 1;
    }
    if (!NT_STATUS_IS_OK(smart_dos_attributes(NULL, NULL, FILE_ATTRIBUTE_ARCHIVE)))
        return 2;
    if (!NT_STATUS_EQUAL(smart_dos_attributes(NULL, NULL, FILE_ATTRIBUTE_READONLY),
                         NT_STATUS_ACCESS_DENIED))
        return 3;
    /* Samba renames each folder it makes. Only one without contents is new. */
    char folder[] = "/tmp/folder-XXXXXX";
    if (!mkdtemp(folder) || age_of(AT_FDCWD, folder) != NEW_DIRECTORY) return 4;
    int fd = open(folder, O_RDONLY | O_DIRECTORY);
    if (mkdirat(fd, "inside", 0700) || age_of(AT_FDCWD, folder) != OLDER) return 5;
    if (unlinkat(fd, "inside", AT_REMOVEDIR) || rmdir(folder)) return 6;
    struct control a = { .mount = 1, .home = {1} };
    struct control b = { .mount = 2, .home = {1}, .edit = 1 };
    if (areas(&a, &b) != SAME_AREA || areas(&b, &a) != UNKNOWN_AREA) return 7;
    b.home[8] = 2;
    if (areas(&a, &b) != OTHER_AREA) return 8;
    b.home[0] = 0;
    if (areas(&a, &b) != UNKNOWN_AREA) return 8;
    struct permit p = {0};
    files_struct first = {0}, others[ARRAY_SIZE(p.keys)] = {0};
    remember_key(&p, (struct resume){ .file = &first, .key = {1} });
    for (size_t i = 0; i < ARRAY_SIZE(others); i++) {
        remember_key(&p, (struct resume){ .file = &others[i], .key = {i + 2} });
        forget_keys(&p, &others[i]);
    }
    if (p.keys[0].file != &first || p.keys[0].key[0] != 1) return 9;
    for (size_t i = 1; i < ARRAY_SIZE(p.keys); i++)
        if (p.keys[i].file || p.keys[i].key[0]) return 10;
    /* A name stays unconfirmed until its own group is safe. If that one fails,
     * a later success must not bring early answers back. */
    struct permit q = { .replaced = 3 };
    settle(&q, 2, true);
    if (q.replaced <= q.safe || name_lost(&q)) return 11;
    settle(&q, 3, false);
    if (q.replaced <= q.safe || !name_lost(&q)) return 12;
    settle(&q, 4, true);
    if (!q.losses || name_lost(&q)) return 13;
    return 0;
}
