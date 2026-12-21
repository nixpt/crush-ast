fn main() {
    let a: i64 = 9223372036854775807;
    println!("{}", a.wrapping_add(1));
}
