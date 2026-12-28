package main

func mean(total int, n int) float64 {
	t := total * 1.0
	return t / n
}

func main() {
	total := 0
	n := 0
	for n < 4 {
		total = total + n*3
		n = n + 1
	}
	fmt.Println(mean(total, n))
	fmt.Println(total / n)
	big := mean(total, n) > 4.0
	if big == false {
		fmt.Println("small")
	} else {
		fmt.Println("big")
	}
}
