# What a computer without UEFI shows when it starts from the medium. The same
# code is the first sector of a USB stick and the BIOS entry of a disc.
.code16
.globl _start
_start:
    ljmp $0, $1f
1:  xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %ss
    movw $0x7c00, %sp
    cld
    sti
    movw $0x0003, %ax
    int $0x10
    movw $text, %si
2:  lodsb
    testb %al, %al
    jz 3f
    movb $0x0e, %ah
    movw $0x0007, %bx
    int $0x10
    jmp 2b
3:  xorw %ax, %ax
    int $0x16
    ljmp $0xffff, $0
text:
    .ascii "\r\n  This computer started in BIOS mode.\r\n\r\n"
    .ascii "  enzimOS Server needs UEFI. Turn on UEFI in the firmware settings\r\n"
    .ascii "  (often F2 or Del right after switching on) and start again.\r\n\r\n"
    .asciz "  Press a key to restart."
# Fails when it doesn't fit the first sector.
.org 440
