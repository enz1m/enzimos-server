/* Exercise the callbacks even when negotiation blocks POSIX requests. */
#include "enzim_smart.c"

int main(void)
{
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
    return 0;
}
