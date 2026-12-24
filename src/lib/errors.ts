// The errors of the Rust side that the window explains in its own words; the
// rest are shown as they come (src-tauri/src/commands/repos.rs).
const EXPLAINED: [string, string][] = [
  ["check-failed:", "repositories.checkFailed"],
  ["file-changed:", "repositories.fileChanged"],
];

export function explain(error: unknown, translate: (key: string) => string): string {
  const text = String(error);
  for (const [start, key] of EXPLAINED) {
    if (text.startsWith(start)) return `${translate(key)}\n\n${text.slice(start.length)}`;
  }
  return text;
}
