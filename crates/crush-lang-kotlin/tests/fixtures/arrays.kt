fun sum(xs: IntArray): Int {
    var total = 0
    for (x in xs) {
        total += x
    }
    return total
}

fun main() {
    val xs = intArrayOf(5, 2, 9, 1, 5, 6)
    for (i in 0 until xs.size) {
        for (j in 0 until xs.size - 1 - i) {
            if (xs[j] > xs[j + 1]) {
                val t = xs[j]
                xs[j] = xs[j + 1]
                xs[j + 1] = t
            }
        }
    }
    for (x in xs) {
        println(x)
    }
    println("sum ${sum(xs)} len ${xs.size}")
}
