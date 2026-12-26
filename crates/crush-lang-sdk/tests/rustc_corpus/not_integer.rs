fn flip(n: i64) -> i64 { !n }
fn small(n: u8) -> u8 { !n }
fn even(n: i32) -> bool { !(n % 2 == 1) }
fn main() {
    println!("{} {}", !5, !0);
    let x = 5;
    println!("{} {}", !x, !x + 1);
    println!("{} {}", !!x, -!x);
    println!("{} {}", flip(-1), flip(9223372036854775807));
    println!("{} {}", small(170), !255u8);
    let w: u32 = 0;
    println!("{}", !w);
    let b: i8 = -128;
    println!("{}", !b);
    let mut m: u16 = 1;
    m = m + 1;
    println!("{}", !m);
    println!("{}", 12 & !4);
    println!("{} {} {}", !true, !(1 > 2), even(4));
    let mut done = false;
    let mut n = 0;
    while !done {
        n += 1;
        done = n > 3;
    }
    println!("{}", n);
}
