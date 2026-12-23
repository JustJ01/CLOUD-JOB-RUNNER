import { firstDifference } from "./model.js";

function node(tag, text, className = "") {
  const el = document.createElement(tag);
  el.textContent = text;
  el.className = className;
  return el;
}
function value(label, text) {
  const group = node("div", "", "case-value");
  group.append(node("span", label), node("pre", text || "(empty)"));
  return group;
}

export function judgeReport(result, tests) {
  const block = node("section", "", "judge-report");
  const cases = result.cases || [];
  const passed = cases.filter((v) => v === "Accepted").length;
  block.append(
    node("h3", "Test cases · " + passed + " of " + tests.length + " passed"),
  );
  tests.forEach((test, i) => {
    const verdict = cases[i] || "Skipped";
    const details = document.createElement("details");
    details.dataset.verdict = verdict;
    const last = i === cases.length - 1;
    details.open = last;
    const head = node("summary", "Case " + (i + 1));
    head.append(node("strong", verdict));
    details.append(head);
    if (last && verdict === "Wrong Answer") {
      const diff = firstDifference(test.expected, result.stdout ?? "");
      if (diff) {
        const describe = (s) =>
          s === null ? "end of output" : JSON.stringify(s);
        details.append(
          node(
            "p",
            "First difference at line " +
              diff.line +
              ", column " +
              diff.column +
              ". Expected " +
              describe(diff.expected) +
              ", received " +
              describe(diff.actual) +
              ".",
            "difference",
          ),
        );
      }
    }
    const fields = node("div", "", "case-comparison");
    fields.append(value("Input", test.stdin), value("Expected", test.expected));
    // The local worker retains stdout for the last case it ran.
    if (last) fields.append(value("Actual", result.stdout));
    details.append(fields);
    block.append(details);
  });
  return block;
}
