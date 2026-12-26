fun isPrime(n: Int): Boolean {
    var d = 2
    while (d * d <= n) {
        if (n % d == 0) {
            return false
        }
        d += 1
    }
    return n > 1
}

fun main() {
    var count = 0
    for (i in 0..<50) {
        if (isPrime(i) && i != 7 || i == 1) {
            println(i)
            count++
        }
    }
    println("count $count")
}
