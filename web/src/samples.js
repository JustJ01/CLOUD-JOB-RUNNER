export const languages = {
  python: { label: "Python", file: "main.py" },
  rust: { label: "Rust", file: "main.rs" },
  cpp: { label: "C++", file: "main.cpp" },
  java: { label: "Java", file: "Main.java" },
};

// All examples are self-contained. The recorder only exports these submissions.
export const samples = [
  {
    language: "python",
    name: "Fibonacci sequence",
    priority: "MEDIUM",
    code: `# Generate the first 10 Fibonacci numbers
def fibonacci(n):
    a, b = 0, 1
    sequence = []
    for _ in range(n):
        sequence.append(a)
        a, b = b, a + b
    return sequence

numbers = fibonacci(10)
print("Fibonacci sequence:")
print(*numbers, sep=", ")`,
  },
  {
    language: "rust",
    name: "Sum of squares",
    priority: "HIGH",
    code: `fn main() {
    let values = [2, 4, 6, 8, 10];
    let sum: i32 = values.iter()
        .map(|x| x * x)
        .sum();

    println!("Sum of squares: {sum}");
}`,
  },
  {
    language: "cpp",
    name: "Sort a vector",
    priority: "LOW",
    code: `#include <algorithm>
#include <iostream>
#include <vector>

int main() {
    std::vector<int> values{9, 2, 7, 4, 1};
    std::sort(values.begin(), values.end());
    for (auto n : values) {
        std::cout << n << " ";
    }
    std::cout << std::endl;
}`,
  },
  {
    language: "java",
    name: "Check a palindrome",
    priority: "MEDIUM",
    code: `public class Main {
    public static void main(String[] args) {
        String word = "racecar";
        String reversed = new StringBuilder(word)
            .reverse().toString();

        System.out.println(word + " is a palindrome: "
            + word.equals(reversed));
    }
}`,
  },
  {
    language: "python",
    name: "Runtime error",
    priority: "LOW",
    expected: "FAILED",
    code: `# This intentional error should never be retried.
def average(values):
    return sum(values) / len(values)

print(average([]))`,
  },
  {
    language: "python",
    name: "Timeout",
    priority: "HIGH",
    timeout: 1,
    expected: "TIMEOUT",
    code: `# The worker stops this job after its time budget.
import time

time.sleep(8)
print("This line should never run.")`,
  },
  {
    language: "python",
    name: "Judge a wrong answer",
    priority: "MEDIUM",
    code: `# Double the input. Try fixing the negative case.
n = int(input())
print(2 * abs(n))`,
    tests: [
      { stdin: "21", expected: "42" },
      { stdin: "-5", expected: "-10" },
      { stdin: "0", expected: "0" },
    ],
  },
].map((s) => ({ timeout: 5, memory_limit: 256, expected: "COMPLETED", ...s }));

export function requestFor({
  language,
  code,
  priority,
  timeout,
  memory_limit,
  tests,
}) {
  return {
    language,
    code,
    priority,
    timeout,
    memory_limit,
    ...(tests?.length && { tests }),
  };
}
