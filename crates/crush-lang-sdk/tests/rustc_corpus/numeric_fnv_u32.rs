fn main() { let mut h: u32 = 2166136261; for n in 0..12 { h = h * 16777619; } println!("{}", h); }
