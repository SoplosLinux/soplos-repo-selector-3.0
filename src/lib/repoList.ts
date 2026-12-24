import { get, writable } from "svelte/store";
import { api } from "./api";
import type { Repo } from "./repos";

// The list of repositories and its unsaved changes. They live here and not in
// the view, that is destroyed when another section is opened: the changes are
// still there when the user comes back.
export const repos = writable<Repo[]>([]);
export const loading = writable(true);
export const saving = writable(false);
/** Files with unsaved changes; the new repositories count as "". */
export const changedFiles = writable<Set<string>>(new Set());

let filesToDelete: string[] = [];
let added = 0;

function changed(file: string) {
  changedFiles.update((files) => new Set(files).add(file));
}

/** Reads the files again. The unsaved changes are lost. */
export async function load() {
  loading.set(true);
  try {
    repos.set(await api.invoke<Repo[]>("list_repos"));
    filesToDelete = [];
    changedFiles.set(new Set());
  } catch (error) {
    console.error("Failed to load repositories", error);
  } finally {
    loading.set(false);
  }
}

/** Called when the view opens: unsaved changes are not read over. */
export async function open() {
  if (get(changedFiles).size === 0 && !get(saving)) await load();
}

export function toggle(repo: Repo) {
  repo.disabled = !repo.disabled;
  repos.update((list) => list);
  changed(repo.file);
}

export function add(repo: Repo) {
  added += 1;
  repos.update((list) => [...list, { ...repo, added }]);
  changed(repo.file);
}

export function replace(old: Repo, repo: Repo) {
  repos.update((list) => list.map((other) => (other === old ? repo : other)));
  changed(repo.file);
}

export function remove(repo: Repo) {
  repos.update((list) => list.filter((other) => other !== repo));
  // The last one of a file takes the file with it.
  if (repo.file && !get(repos).some((other) => other.file === repo.file)) filesToDelete.push(repo.file);
  changed(repo.file);
}

/** Saves the changes. The files that stay the same are not written. */
export async function save() {
  saving.set(true);
  try {
    await api.invoke("save_repos", { repos: get(repos), filesToDelete });
    await load();
  } catch (error) {
    // Another program changed a file: the list is not the real one any more.
    if (String(error).startsWith("file-changed:")) await load();
    throw error;
  } finally {
    saving.set(false);
  }
}

/** Converts a whole .list file, keeping the unsaved changes of the others. */
export async function modernize(file: string) {
  await api.invoke("modernize_file", { file });
  if (get(changedFiles).size === 0) return load();
  const kept = get(repos).filter((repo) => repo.file !== file);
  const known = new Set([...kept.map((repo) => repo.file), ...filesToDelete, file]);
  const found = await api.invoke<Repo[]>("list_repos");
  repos.set([...kept, ...found.filter((repo) => !known.has(repo.file))]);
}
