public class Arrays {
    static int sum(int[] xs) {
        int total = 0;
        for (int x : xs) {
            total += x;
        }
        return total;
    }

    public static void main(String[] args) {
        var xs = new int[] {5, 2, 9, 1, 5, 6};
        for (int i = 0; i < xs.length; i++) {
            for (int j = 0; j < xs.length - 1 - i; j++) {
                if (xs[j] > xs[j + 1]) {
                    int t = xs[j];
                    xs[j] = xs[j + 1];
                    xs[j + 1] = t;
                }
            }
        }
        for (int x : xs) {
            System.out.println(x);
        }
        System.out.println("sum " + sum(xs) + " len " + xs.length);
    }
}
