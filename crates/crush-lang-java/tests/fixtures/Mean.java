public class Mean {
    static double mean(long total, int n) {
        double t = total;
        return t / n;
    }

    public static void main(String[] args) {
        long total = 0L;
        int n = 0;
        while (n < 4) {
            total = total + n * 3;
            n = n + 1;
        }
        System.out.println(mean(total, n));
        System.out.println(total / n);
        boolean big = mean(total, n) > 4;
        if (!big) {
            System.out.println("small");
        } else {
            System.out.println("big");
        }
    }
}
