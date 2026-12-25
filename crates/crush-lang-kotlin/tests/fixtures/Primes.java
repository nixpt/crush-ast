public class Primes {
    static boolean isPrime(int n) {
        int d = 2;
        while (d * d <= n) {
            if (n % d == 0) {
                return false;
            }
            d += 1;
        }
        return n > 1;
    }

    public static void main(String[] args) {
        int count = 0;
        for (int i = 0; i < 50; i++) {
            if (isPrime(i) && i != 7 || i == 1) {
                System.out.println(i);
                count++;
            }
        }
        System.out.println("count " + count);
    }
}
