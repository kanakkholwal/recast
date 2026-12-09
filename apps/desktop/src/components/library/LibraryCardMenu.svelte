<script lang="ts">
import { MoreHorizontal } from "@recast/icons";
import { Button } from "@recast/ui/button";
import * as DropdownMenu from "@recast/ui/dropdown-menu";
import { cn } from "@recast/ui/utils";
import type { Snippet } from "svelte";
import type { LibraryView } from "$lib/library/card-styles";

interface Props {
	view: LibraryView;
	/** Menu width class; item labels differ per page. */
	contentClass?: string;
	children: Snippet;
}

let { view, contentClass = "w-44", children }: Props = $props();
</script>

<DropdownMenu.Root>
  <DropdownMenu.Trigger>
    {#snippet child({ props })}
      <Button
        {...props as Record<string, unknown>}
        variant="ghost"
        size="icon-sm"
        class={cn(
          "size-7 opacity-0 transition-opacity duration-200 group-hover/card:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100",
          view === "grid" &&
            "border border-border/60 bg-background/80 text-foreground/70 backdrop-blur-md hover:bg-background hover:text-foreground",
        )}
        title="More actions"
      >
        <MoreHorizontal size={14} />
      </Button>
    {/snippet}
  </DropdownMenu.Trigger>
  <DropdownMenu.Content align="end" size="sm" class={contentClass}>
    {@render children()}
  </DropdownMenu.Content>
</DropdownMenu.Root>
