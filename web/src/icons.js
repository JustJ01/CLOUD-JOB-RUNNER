import {
  Activity,
  ArrowRight,
  ArrowUpRight,
  BookOpen,
  Boxes,
  Check,
  ChevronDown,
  ChevronRight,
  CircleCheck,
  CircleHelp,
  CircleX,
  Clock3,
  CodeXml,
  Copy,
  Cpu,
  Database,
  Download,
  History,
  Hourglass,
  Inbox,
  Layers,
  ListOrdered,
  LoaderCircle,
  Maximize2,
  MemoryStick,
  Minimize2,
  Moon,
  Play,
  RefreshCw,
  RotateCcw,
  Search,
  Server,
  Sun,
  Terminal,
  Timer,
  Workflow,
  X,
  Ban,
  SquareTerminal,
  Container,
} from "lucide";

const icons = {
  Activity,
  ArrowRight,
  ArrowUpRight,
  BookOpen,
  Boxes,
  Check,
  ChevronDown,
  ChevronRight,
  CircleCheck,
  CircleHelp,
  CircleX,
  Clock3,
  CodeXml,
  Copy,
  Cpu,
  Database,
  Download,
  History,
  Hourglass,
  Inbox,
  Layers,
  ListOrdered,
  LoaderCircle,
  Maximize2,
  MemoryStick,
  Minimize2,
  Moon,
  Play,
  RefreshCw,
  RotateCcw,
  Search,
  Server,
  Sun,
  Terminal,
  Timer,
  Workflow,
  X,
  Ban,
  SquareTerminal,
  Container,
};
export function icon(name, cls = "") {
  // All SVG elements and attributes come from the bundled Lucide icons.
  const paths = icons[name]
    .map(
      ([tag, attrs]) =>
        `<${tag} ${Object.entries(attrs)
          .map(([k, v]) => `${k}="${v}"`)
          .join(" ")}/>`,
    )
    .join("");
  return `<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" class="ico ${cls}">${paths}</svg>`;
}
export const langIcon = (lang) => {
  const parts = {
    python:
      '<path fill="#3678aa" d="M12 1c-5 0-5.5 1.7-5.5 4v2H12v1H4.5Q1 8 1 13q0 4 3.5 4H6v-2q0-3.5 3.5-3.5h5q3 0 3-3V5c0-2.6-1-4-5.5-4Z"/><circle cx="9.2" cy="4.1" r="1.05" fill="white"/><g transform="rotate(180 12 12)"><path fill="#ffcb38" d="M12 1c-5 0-5.5 1.7-5.5 4v2H12v1H4.5Q1 8 1 13q0 4 3.5 4H6v-2q0-3.5 3.5-3.5h5q3 0 3-3V5c0-2.6-1-4-5.5-4Z"/><circle cx="9.2" cy="4.1" r="1.05" fill="white"/></g>',
    rust:
      '<g fill="currentColor"><circle cx="12" cy="12" r="9.2" fill="none" stroke="currentColor" stroke-width="2"/>' +
      Array.from(
        { length: 16 },
        (_, i) =>
          `<path d="M10.6 2.9 12 0l1.4 2.9Z" transform="rotate(${i * 22.5} 12 12)"/>`,
      ).join("") +
      '<path fill-rule="evenodd" d="M5 8h9q5 0 3 4l-1.5 1 2 2H19v2h-4l-3-4h-2v2h1v2H5v-2h2v-5H5Zm5 2v1.5h3Q15 11 13 10Z"/></g>',
    java: '<g fill="none" stroke-width="1.6" stroke-linecap="round"><path d="M14 1c3 4-10 4-4 10M17 5c-8 4 0 4-4 7" stroke="#ed6616"/><path d="M5 12q4 2 12 0M4 13l3 6q5 2 9 0l2-6m1 0q5 0 0 4m-16 4q9 3 17 0" stroke="#3785b8"/></g>',
    cpp: '<path fill="#4b9ad5" d="M12 0 23 6v12l-11 6L1 18V6Z"/><path fill="#19528f" d="M23 6v12l-11 6L1 18Z"/><path d="M14 8a5.4 5.4 0 1 0 0 8" fill="none" stroke="white" stroke-width="3"/><path d="M13 12h4m-2-2v4m2-2h4m-2-2v4" stroke="white" stroke-width="1.1"/>',
  };
  return `<svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24">${parts[lang] || ""}</svg>`;
};
export function rank(value) {
  const n = { LOW: 1, MEDIUM: 2, HIGH: 3 }[value];
  return `<svg aria-hidden="true" class="rank" viewBox="0 0 16 16">${[1, 2, 3].map((i) => `<rect width="3.4" rx=".75" x="${i * 5 - 4}" y="${15 - i * 4}" height="${i * 4}" fill="${i <= n ? ["", "#508ee7", "#eaa029", "#eb7161"][n] : "#c6d0d8"}"/>`).join("")}</svg>`;
}
