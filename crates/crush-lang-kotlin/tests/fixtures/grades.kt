fun grade(score: Int) = if (score >= 90) "A" else if (score >= 80) "B" else "C"

fun hash(h: Int, x: Int): Int = h * 31 + x

fun main() {
    val scores = arrayOf(95, 83, 71)
    var h = 0
    for (i in scores.size - 1 downTo 0) {
        val score = scores[i]
        h = hash(h, score)
        println("$i: $score -> ${grade(score)}")
    }
    for (k in 1..6) {
        h = hash(h, k)
    }
    println("hash $h")
    val best = if (h > 0) h else -h
    println(best)
}
