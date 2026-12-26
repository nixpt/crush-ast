public class Grades {
    static String grade(int score) {
        if (score >= 90) {
            return "A";
        } else if (score >= 80) {
            return "B";
        }
        return "C";
    }

    static int hash(int h, int x) {
        return h * 31 + x;
    }

    public static void main(String[] args) {
        int[] scores = {95, 83, 71};
        int h = 0;
        for (int i = scores.length - 1; i >= 0; i--) {
            int score = scores[i];
            h = hash(h, score);
            System.out.println(i + ": " + score + " -> " + grade(score));
        }
        for (int k = 1; k <= 6; k++) {
            h = hash(h, k);
        }
        System.out.println("hash " + h);
        int best = h;
        if (h < 0) {
            best = -h;
        }
        System.out.println(best);
    }
}
