fn shift(a: i32, s: i32) -> i32 { a << s }
fn shl64(a: i64, s: u32) -> i64 { a << s }
fn shr(a: i32, s: i32) -> i32 { a >> s }
fn shl8(a: u8, s: u32) -> u8 { a << s }
fn main() {
    println!("{}", shift(1, 33));
    println!("{}", shift(1, 32));
    println!("{}", shift(3, 30));
    println!("{}", shr(-8, 33));
    println!("{}", shr(-8, 1));
    println!("{}", shl8(200, 33));
    // i64 `<<` wraps at the bit pattern (rustc -O); the count is masked.
    println!("{}", shl64(1, 63));
    println!("{}", shl64(-1, 63));
    println!("{}", shl64(-9223372036854775808, 1));
    println!("{}", shl64(9223372036854775807, 100));
}
