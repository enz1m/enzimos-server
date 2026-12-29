/* SPDX-License-Identifier: GPL-3.0-or-later */
NTSTATUS lease_create_file(vfs_handle_struct *handle, struct smb_request *req,
                           files_struct *dirfsp, struct smb_filename *name,
                           uint32_t access, uint32_t share, uint32_t disposition,
                           uint32_t options, uint32_t attributes, uint32_t oplock,
                           const struct smb2_lease *lease, uint64_t allocation,
                           uint32_t private_flags, struct security_descriptor *sd,
                           struct ea_list *ea, files_struct **result, int *info,
                           const struct smb2_create_blobs *in, struct smb2_create_blobs *out);
NTSTATUS lease_durable_disconnect(vfs_handle_struct *handle, files_struct *fsp,
                                  const DATA_BLOB old_cookie, TALLOC_CTX *mem_ctx,
                                  DATA_BLOB *new_cookie);
NTSTATUS lease_durable_reconnect(vfs_handle_struct *handle, struct smb_request *req,
                                 struct smbXsrv_open *op, const DATA_BLOB old_cookie,
                                 const struct smb2_lease *lease, TALLOC_CTX *mem_ctx,
                                 files_struct **result, DATA_BLOB *new_cookie);
