// Mirrors the Rust `Repo` struct in src-tauri/src/sources_file.rs.
export interface Repo {
  disabled: boolean;
  type: string;
  uri: string;
  distribution: string;
  components: string;
  comment: string;
  signedBy: string;
  file: string;
  format: string;
  /** Its place in the file and the text it was read from, sent back as they came. */
  index?: number;
  stamp?: string;
  /** Number of one added in the window, that has no place yet. */
  added?: number;
}

export function emptyRepo(): Repo {
  return {
    disabled: false,
    type: "deb",
    uri: "",
    distribution: "",
    components: "main",
    comment: "",
    signedBy: "",
    file: "",
    format: "legacy",
  };
}

/** The same for a repository while the list is open, whatever is edited in it. */
export function repoKey(repo: Repo): string {
  return repo.index === undefined ? `new ${repo.added}` : `${repo.file} ${repo.index}`;
}

export function matchesSearch(repo: Repo, query: string): boolean {
  if (!query) return true;
  const q = query.toLowerCase();
  return (
    repo.uri.toLowerCase().includes(q) ||
    repo.distribution.toLowerCase().includes(q) ||
    repo.components.toLowerCase().includes(q) ||
    repo.comment.toLowerCase().includes(q)
  );
}
