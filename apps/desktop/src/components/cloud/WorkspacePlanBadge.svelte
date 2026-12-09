<script lang="ts">
import { Crown } from "@recast/icons";
import { cn } from "@recast/ui/utils";
import { planLabel } from "$components/settings/cloud-signin.logic";

let { plan }: { plan: string } = $props();
</script>

<span
  class={cn(
    "inline-flex shrink-0 items-center gap-0.5 rounded-full px-1.5 py-px text-[9px] font-bold uppercase tracking-wide",
    plan !== "free"
      ? "bg-primary/10 text-primary ring-1 ring-inset ring-primary/30"
      : "bg-muted text-muted-foreground ring-1 ring-inset ring-border/50",
  )}
>
  {#if plan !== "free"}<Crown class="size-2" />{/if}
  {planLabel(plan)}
</span>
