<script lang="ts">
import { ConfirmDialog, RenameDialog } from "$components/recast";
import type { createLibraryPage } from "$lib/library/library-page.svelte";
import type { RecordingEntry } from "$lib/recorder-types";

interface Props {
	lib: ReturnType<typeof createLibraryPage>;
	/** Singular, lowercase: "export", "recording". */
	noun: string;
	bulkDeleteOpen: boolean;
	renameTarget: RecordingEntry | null;
	deleteTarget: RecordingEntry | null;
}

let {
	lib,
	noun,
	bulkDeleteOpen = $bindable(),
	renameTarget = $bindable(),
	deleteTarget = $bindable(),
}: Props = $props();

const plural = (n: number) => `${n} ${noun}${n === 1 ? "" : "s"}`;
</script>

{#if bulkDeleteOpen}
  <ConfirmDialog
    open={true}
    title={`Move ${plural(lib.selectedCount)} to trash?`}
    description={`The selected ${noun}s will be sent to the recycle bin. You can restore them from there if needed.`}
    confirmLabel="Move to trash"
    variant="destructive"
    onConfirm={lib.selection.bulkDelete}
    onOpenChange={(v) => {
      if (!v) bulkDeleteOpen = false;
    }}
  />
{/if}

{#if renameTarget}
  {@const target = renameTarget}
  <RenameDialog
    open={true}
    title={`Rename ${noun}`}
    label="New filename"
    initialValue={target.filename}
    onSave={async (next) => {
      await lib.handleRename(target, next);
    }}
    onOpenChange={(v) => {
      if (!v) renameTarget = null;
    }}
  />
{/if}

{#if deleteTarget}
  {@const target = deleteTarget}
  <ConfirmDialog
    open={true}
    title={`Move ${noun} to trash?`}
    description={`“${target.filename}” will be sent to the recycle bin. You can restore it from there if needed.`}
    confirmLabel="Move to trash"
    variant="destructive"
    onConfirm={async () => {
      await lib.handleDelete(target);
    }}
    onOpenChange={(v) => {
      if (!v) deleteTarget = null;
    }}
  />
{/if}
