package main

func sum(xs []int) int {
	total := 0
	for x := range xs {
		total = total + x
	}
	return total
}

func main() {
	a := 5
	b := 2
	c := 9
	d := 1
	e := 5
	f := 6
	fmt.Println(d)
	fmt.Println(b)
	fmt.Println(a)
	fmt.Println(e)
	fmt.Println(f)
	fmt.Println(c)
	fmt.Println("sum " + (a + b + c + d + e + f) + " len " + 6)
}
