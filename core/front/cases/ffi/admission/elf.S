.text
#if !defined(HOST_LIBC)
.globl hfl_touch
.type hfl_touch,@function
hfl_touch:
#if defined(TYPED)
    mov malloc(%rip),%eax
#else
    xor %eax,%eax
#endif
    ret
.size hfl_touch, .-hfl_touch

.data
#endif
#if defined(DLOPEN)
    .quad dlopen
#elif defined(TYPED)
    .type malloc,@object
#elif defined(VERSIONED)
    .symver bad_malloc, malloc@GLIBC_999.0
    .quad bad_malloc
#elif defined(VERSIONED_OK)
    .symver floor_malloc, malloc@GLIBC_2.2.5
    .quad floor_malloc
#elif defined(HOST_LIBC)
    .text
    .globl dlopen, malloc
    .type dlopen,@function
    .type malloc,@function
dlopen:
malloc:
    xor %eax,%eax
    ret
#endif

#if !defined(HOST_LIBC)
.section .hirsel_abi,"a",@progbits
.ascii "hfl_touch stack () -> i32\n"
#endif
.section .note.GNU-stack,"",@progbits
