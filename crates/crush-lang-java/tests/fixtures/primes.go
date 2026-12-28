package main

func isPrime(n int) bool {
	d := 2
	for d*d <= n {
		if n%d == 0 {
			return false
		}
		d = d + 1
	}
	return n > 1
}

func main() {
	count := 0
	for i := 0; i < 50; i++ {
		if isPrime(i) && i != 7 || i == 1 {
			fmt.Println(i)
			count++
		}
	}
	fmt.Println("count " + count)
}
