/* SPDX-License-Identifier: GPL-3.0-or-later */
struct activity *ahead_pool(const char *path);
void ahead_save(struct activity *a);
void ahead_read(files_struct *fsp, off_t offset, size_t bytes, struct activity *a);
void ahead_closed(const files_struct *fsp);
void ahead_reader(struct activity *a, files_struct *file);
void ahead_pending(struct activity *a, TALLOC_CTX *req);
int ahead_drain(const files_struct *file);
