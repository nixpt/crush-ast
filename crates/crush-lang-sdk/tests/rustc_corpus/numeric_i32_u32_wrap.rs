fn add_i32(a: i32, b: i32) -> i32 { a + b }
fn sub_i32(a: i32, b: i32) -> i32 { a - b }
fn mul_i32(a: i32, b: i32) -> i32 { a * b }
fn add_u32(a: u32, b: u32) -> u32 { a + b }
fn mul_u32(a: u32, b: u32) -> u32 { a * b }
fn main() {
    println!("{}", add_i32(2147483600, 100));
    println!("{}", sub_i32(-2147483648, 1));
    println!("{}", mul_i32(65536, 65536));
    println!("{}", add_u32(4294967290, 10));
    println!("{}", mul_u32(65536, 65536));
}
