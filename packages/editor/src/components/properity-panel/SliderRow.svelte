<script lang="ts">
import { SliderRow, type SliderRowProps } from "@recast/ui/slider-row";
import { cn } from "@recast/ui/utils";

// Same row margin as the editor's PropRow.
let { class: className, ...rest }: SliderRowProps = $props();
</script>

<SliderRow {...rest} class={cn("mb-2 last:mb-0", className)} />
