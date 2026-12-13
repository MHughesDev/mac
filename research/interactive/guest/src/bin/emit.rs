use orbit_window_guest::fixture;
fn main() {
    println!(".text\n.p2align 2\n.globl _main\n_main:");
    for word in fixture() {
        if word >> 26 == 0x25 {
            println!(
                "    bl _bridge_{}",
                ["create", "receive", "present", "close"][(word & 3) as usize]
            );
        } else {
            println!("    .long 0x{word:08x}");
        }
    }
}
