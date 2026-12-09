<script lang="ts">
import { PropRow, type PropRowProps } from "@recast/ui/prop-row";
import { cn } from "@recast/ui/utils";

// Inspector panels stack rows with no gap container, so each row carries its own bottom margin.
let { class: className, ...rest }: PropRowProps = $props();
</script>

<PropRow {...rest} class={cn("mb-2 last:mb-0", className)} />
