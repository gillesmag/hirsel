.text
.globl _hfl_touch
_hfl_touch:
#if defined(SELECTOR)
    bl _objc_msgSend
    b _objc_msgSend$description
#else
    mov w0, #0
    ret
#endif

#if defined(APPKIT)
.section __DATA,__objc_classrefs,regular
    .quad _OBJC_CLASS_$_NSApplication
#endif

.section __TEXT,__hirsel_abi,regular
.ascii "hfl_touch stack () -> i32\n"
