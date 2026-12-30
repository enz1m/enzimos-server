/* SPDX-License-Identifier: GPL-3.0-or-later */
/* Names that Samba takes for equal need the same hash. */
#include "enzim_list.c"
#include "copy_names.h"

int main(void)
{
    const char *blocked[] = {
        "a/../b", "./b", "a/.Zfs/snapshot/x", ".snapshots/a", "a/@GMT-2026/x",
        ".recycle/me/a", "a/$RECYCLE.BIN/b", ".Trash/1", ".Trash-123/a", ".Trashes/a",
        ".Enzimos-restore-deleted/a", "a/.enzimos-upload-b", ".enzimos-recovering-0",
        ".files-app-stage.1/.enzimos-restore-x/a",
    };
    for (size_t i = 0; i < ARRAY_SIZE(blocked); i++)
        if (ordinary_name(blocked[i])) return 9;
    if (!ordinary_name("a/.files-app-stage.ab.1/0") || !ordinary_name(".config/.env") ||
        !ordinary_name(".snapshots.txt") || !ordinary_name(".Trash-notes")) return 10;
    for (codepoint_t c = 1; c < 0x20000; c++) {
        codepoint_t others[] = { toupper_m(c), tolower_m(c), toupper_m(tolower_m(c)) };
        char name[8] = "x", other[8] = "X";
        uint32_t hash, same;
        if ((c >= 0xd800 && c < 0xe000) || push_codepoint(name + 1, c) < 1 ||
            !hash_name(name, &hash))
            continue;
        for (size_t i = 0; i < ARRAY_SIZE(others); i++) {
            memset(other + 1, 0, sizeof(other) - 1);
            if (push_codepoint(other + 1, others[i]) > 0 && strequal(name, other) &&
                (!hash_name(other, &same) || same != hash))
                return 1;
        }
    }
    uint32_t a, b;
    return !hash_name("desktop.ini", &a) || !hash_name("Desktop.INI", &b) || a != b ||
           !hash_name("desktop.inf", &b) || a == b;
}
