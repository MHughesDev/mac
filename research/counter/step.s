// Original Orbit fixture. Keep the two routines in one named text section.
.section __TEXT,__orbit,regular,pure_instructions
.p2align 2
.globl _orbit_step
_orbit_step:
    add w0, w0, w1
    and w0, w0, #255
    ret

// Return a grayscale pixel for a 16 x 16 fill meter, in row-major order.
// Both arguments are in the range 0..255. A negative difference lights a pixel.
.globl _orbit_pixel
_orbit_pixel:
    sub w0, w1, w0
    asr w0, w0, #31
    and w0, w0, #255
    ret
