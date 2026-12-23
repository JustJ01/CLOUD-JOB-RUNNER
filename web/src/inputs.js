import { api, setKey, hasKey } from "./client.js";
const $ = (id) => document.getElementById(id);
let input = "",
  tests = [];
export function attachAccess(refresh) {
  const form = $("unlock");
  const login = () => {
    if (!$("access").open) $("access").showModal();
    $("token").focus();
  };
  $("access").oncancel = (e) => e.preventDefault();
  $("logout").hidden = false;
  $("logout").onclick = () => {
    setKey("");
    location.reload();
  };
  window.addEventListener("login-needed", login);
  form.onsubmit = async (e) => {
    e.preventDefault();
    $("key-error").textContent = "";
    setKey($("token").value.trim());
    try {
      await api("/stats");
      form.reset();
      $("access").close();
      refresh();
    } catch (e) {
      setKey("");
      $("key-error").textContent = e.message;
    }
  };
  if (!hasKey()) login();
}
export function payload() {
  return tests.length ? { tests } : { stdin: input };
}
export function resetInputs(submission = {}) {
  input = submission.stdin || "";
  tests = submission.tests || [];
  $("inputs").textContent = tests.length
    ? tests.length + " test" + (tests.length === 1 ? "" : "s")
    : input
      ? "Edit input"
      : "Input & tests";
}
export function editInputs(show, dialog) {
  show(
    "Input & tests",
    `<p>Run once with standard input, or check up to eight cases. Each case starts in a fresh container. Judging stops at the first unsuccessful case.</p>
 <label class="case-mode"><input type="checkbox" id="judge-on"> Check expected output</label>
 <div id="cases"></div><div class="actions"><button id="add-case" class="btn">Add case</button><span class="spacer"></span><button class="btn" id="clear-inputs">Clear</button><button class="btn primary" id="apply-inputs">Apply</button></div>`,
  );
  const rows = $("cases");
  const toggle = $("judge-on");
  toggle.checked = tests.length > 0;
  function update() {
    rows.classList.toggle("single", !toggle.checked);
    $("add-case").hidden = !toggle.checked || rows.children.length >= 8;
    [...rows.children].forEach((el, i) => {
      el.querySelector("strong").textContent = toggle.checked
        ? "Case " + (i + 1)
        : "Standard input";
      el.querySelector("button").hidden =
        rows.children.length === 1 || !toggle.checked;
    });
  }
  function add(v) {
    const row = document.createElement("div");
    row.className = "case";
    row.innerHTML =
      '<div class="actions"><strong></strong><span class="spacer"></span><button>Remove</button></div><textarea aria-label="Standard input" placeholder="Standard input"></textarea><textarea aria-label="Expected output" placeholder="Expected output"></textarea>';
    row.children[1].value = v.stdin;
    row.children[2].value = v.expected;
    row.querySelector("button").onclick = () => {
      row.remove();
      update();
    };
    rows.append(row);
    update();
  }
  (tests.length ? tests : [{ stdin: input, expected: "" }]).forEach(add);
  toggle.onchange = update;
  $("add-case").onclick = () => add({ stdin: "", expected: "" });
  $("clear-inputs").onclick = () => {
    resetInputs();
    dialog.close();
  };
  $("apply-inputs").onclick = () => {
    tests = toggle.checked
      ? [...rows.children].map((row) => ({
          stdin: row.children[1].value,
          expected: row.children[2].value,
        }))
      : [];
    input = tests.length ? "" : rows.firstChild.children[1].value;
    resetInputs(payload());
    dialog.close();
  };
}
