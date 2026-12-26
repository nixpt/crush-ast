fun mean(total: Long, n: Int): Double {
    val t = total.toDouble()
    return t / n
}

fun main() {
    var total = 0L
    var n = 0
    while (n < 4) {
        total = total + n * 3
        n = n + 1
    }
    println(mean(total, n))
    println(total / n)
    val big = mean(total, n) > 4
    if (!big) {
        println("small")
    } else {
        println("big")
    }
}
