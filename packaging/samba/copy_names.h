/* SPDX-License-Identifier: GPL-3.0-or-later */
#pragma once

static bool ordinary_name(const char *name)
{
    /* Files publishes through a private dot directory. Exclude server
     * staging, versions and trash on both handles, even below that directory. */
    static const char *const reserved[] = {
        ".", "..", ".zfs", ".snapshots", ".recycle", "$RECYCLE.BIN", ".Trash", ".Trashes",
    };
    static const char *const prefixes[] = {
        "@GMT-", ".enzimos",
    };
    while (name && *name) {
        size_t n = strcspn(name, "/");
        if (!n) return false;
        for (size_t i = 0; i < ARRAY_SIZE(reserved); i++)
            if (n == strlen(reserved[i]) && !strncasecmp_m(name, reserved[i], n)) return false;
        for (size_t i = 0; i < ARRAY_SIZE(prefixes); i++) {
            size_t len = strlen(prefixes[i]);
            if (n >= len && !strncasecmp_m(name, prefixes[i], len)) return false;
        }
        if (n > 7 && !strncasecmp_m(name, ".Trash-", 7) &&
            strspn(name + 7, "0123456789") == n - 7) return false;
        if (!name[n]) return true;
        name += n + 1;
    }
    return false;
}
