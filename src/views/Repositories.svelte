<script lang="ts">
  import { onMount } from "svelte";
  import { _ } from "svelte-i18n";
  import { Search, Plus, Save, ListTree } from "lucide-svelte";
  import { emptyRepo, matchesSearch, repoKey, type Repo } from "../lib/repos";
  import * as list from "../lib/repoList";
  import { explain } from "../lib/errors";
  import RepoRow from "../components/RepoRow.svelte";
  import RepoFormModal from "../components/RepoFormModal.svelte";
  import Modal from "../components/Modal.svelte";

  const { repos, loading, saving, changedFiles } = list;

  let query = "";
  let formTarget: Repo | null = null;
  let deleteTarget: Repo | null = null;
  let errorMessage: string | null = null;

  onMount(list.open);

  $: dirty = $changedFiles.size > 0;
  $: filtered = $repos.filter((r) => matchesSearch(r, query));

  function confirmDelete() {
    if (deleteTarget) list.remove(deleteTarget);
    deleteTarget = null;
  }

  function saveForm(draft: Repo) {
    if (formTarget && $repos.includes(formTarget)) list.replace(formTarget, draft);
    else list.add(draft);
    formTarget = null;
  }

  async function modernize(repo: Repo) {
    try {
      await list.modernize(repo.file);
    } catch (error) {
      console.error("Failed to modernize repository", error);
      errorMessage = explain(error, $_);
    }
  }

  async function applyChanges() {
    try {
      await list.save();
    } catch (error) {
      console.error("Failed to save repositories", error);
      errorMessage = explain(error, $_);
    }
  }
</script>

<div class="flex items-center gap-2 mb-4">
  <div class="relative flex-1">
    <Search size={14} class="absolute left-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
    <input
      bind:value={query}
      placeholder={$_("repositories.searchPlaceholder")}
      class="w-full bg-surface-2 border border-border rounded pl-8 pr-3 py-2 text-[0.82rem] text-text-bright placeholder:text-text-muted outline-none focus-visible:ring-2 focus-visible:ring-primary/60"
    />
  </div>
  <button
    class="flex items-center gap-1.5 px-3 py-2 rounded border border-border text-text hover:bg-surface hover:text-text-bright text-[0.8rem]"
    on:click={() => (formTarget = emptyRepo())}
  >
    <Plus size={14} />
    {$_("repositories.add")}
  </button>
  <button
    class="flex items-center gap-1.5 px-3 py-2 rounded bg-primary hover:bg-primary-hover text-text-bright text-[0.8rem] font-semibold disabled:opacity-40 disabled:cursor-not-allowed"
    disabled={!dirty || $saving}
    on:click={applyChanges}
  >
    <Save size={14} />
    {$saving ? $_("repositories.applying") : $_("repositories.apply")}
  </button>
</div>

{#if $loading}
  <p class="text-text-muted text-[0.85rem]">{$_("common.loading")}</p>
{:else if filtered.length === 0}
  <div class="h-full flex flex-col items-center justify-center gap-2 text-center py-10">
    <ListTree size={56} class="text-text-muted" />
    <p class="text-[0.85rem] text-text-muted">{$_("repositories.empty")}</p>
  </div>
{:else}
  <div class="flex flex-col gap-2">
    {#each filtered as repo (repoKey(repo))}
      <RepoRow
        {repo}
        changed={$changedFiles.has(repo.file)}
        onToggle={list.toggle}
        onEdit={(r) => (formTarget = r)}
        onDelete={(r) => (deleteTarget = r)}
        onModernize={modernize}
      />
    {/each}
  </div>
{/if}

{#if formTarget}
  <RepoFormModal repo={formTarget} onSave={saveForm} onClose={() => (formTarget = null)} />
{/if}

{#if deleteTarget}
  <Modal variant="danger" title={$_("repositories.deleteConfirmTitle")} confirmLabel={$_("repositories.delete")} onClose={() => (deleteTarget = null)} onConfirm={confirmDelete}>
    <p>{$_("repositories.deleteConfirmBody")}</p>
  </Modal>
{/if}

{#if errorMessage}
  <Modal variant="info" title={$_("common.errorTitle")} onClose={() => (errorMessage = null)}>
    <p class="whitespace-pre-line break-words">{errorMessage}</p>
  </Modal>
{/if}
