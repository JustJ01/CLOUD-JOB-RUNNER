export const stressDefaults = {
  fast: {
    language: "python",
    code: `# Sum a list of integers. Can you spot the bug?
values = list(map(int, input().split()))
print(sum(abs(x) for x in values))`,
  },
  reference: {
    language: "python",
    code: `values = list(map(int, input().split()))
total = 0
for x in values:
    total += x
print(total)`,
  },
  generator: {
    language: "python",
    code: `# Each iteration reads a different seed.
import random
rng = random.Random(int(input()))
print(*(rng.randint(-9, 9) for _ in range(8)))`,
  },
};
export const growthDefault = {
  language: "python",
  code: `# The estimator sends N on standard input.
n = int(input())
total = 0
for _ in range(20):
    for i in range(n):
        total += i % 17
print(total)`,
};

export const starters = {
  python: `# Max sum of a non-empty contiguous segment
a = list(map(int, input().split()))
# This version misses an edge case.
best = current = 0
for x in a:
    current = max(x, current + x)
    best = max(best, current)
print(best)`,
  cpp: `#include <iostream>
using namespace std;
int main() {
    int x;
    while (cin >> x) {
        // Update the best segment.
    }
}`,
  rust: `use std::io::{self, Read};
fn main() {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).unwrap();
    for x in text.split_whitespace() {
        let n: i64 = x.parse().unwrap();
        // Update the best segment.
    }
}`,
  java: `import java.util.*;
public class Main {
    public static void main(String[] args) {
        Scanner sc = new Scanner(System.in);
        while (sc.hasNextInt()) {
            int x = sc.nextInt();
            // Update the best segment.
        }
    }
}`,
};
export const raceDefaults = {
  python: `n = int(input())
print(sum(i*i for i in range(1, n+1)) % 1000000007)`,
  cpp: `#include <iostream>
int main() {
    long long n, sum = 0;
    std::cin >> n;
    for (long long i = 1; i <= n; ++i)
        sum = (sum + i*i) % 1000000007;
    std::cout << sum << "\\n";
}`,
  rust: `fn main() {
    let mut s = String::new();
    std::io::stdin().read_line(&mut s).unwrap();
    let n: u64 = s.trim().parse().unwrap();
    let answer = (1..=n).fold(0, |s,i|
        (s + i*i) % 1_000_000_007);
    println!("{answer}");
}`,
  java: `import java.util.Scanner;
public class Main {
    public static void main(String[] args) {
        int n = new Scanner(System.in).nextInt();
        long sum = 0;
        for (long i=1; i<=n; i++)
            sum = (sum + i*i) % 1000000007;
        System.out.println(sum);
    }
}`,
};
export function answer(n) {
  const x = BigInt(n);
  return String(((x * (x + 1n) * (2n * x + 1n)) / 6n) % 1000000007n);
}
