// Original Orbit fixture. Keep the entire routine in one named text section.
.section __TEXT,__orbit,regular,pure_instructions
.p2align 2
.globl _orbit_step
_orbit_step:
    add w0, w0, w1
    and w0, w0, #255
    ret
