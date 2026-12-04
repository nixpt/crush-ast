fn add(a: i32, b: i32) -> i32 { a.wrapping_add(b) }
fn sub(a: i32, b: i32) -> i32 { a.wrapping_sub(b) }
fn mul(a: i32, b: i32) -> i32 { a.wrapping_mul(b) }
fn main() {
    println!("{}", add(2147483647, 1));
    println!("{}", sub(-2147483648, 1));
    println!("{}", mul(65536, 65536));
    println!("{}", (5i32).wrapping_neg());
    println!("{}", (-2147483648i32).wrapping_neg());
    println!("{}", (-2147483648i32).wrapping_div(-1));
    println!("{}", (1i32).wrapping_shl(33));
    println!("{}", (-8i32).wrapping_shr(33));
    println!("{}", (200u8).wrapping_mul(2));
}
